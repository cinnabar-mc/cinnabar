//! Publishes dropped items, falling blocks, primed TNT and ropes as renderer geometry.
use std::sync::Arc;

use assets::{
    BlockFace, ItemVisualRoute, MATERIAL_FLAG_FOLIAGE_TINT, MATERIAL_FLAG_GRASS_TINT,
    MATERIAL_FLAG_NORMAL_DIMMING, MATERIAL_FLAG_TINT_MASK, MATERIAL_FLAG_WATER_TINT, NetworkIdMode,
    RuntimeAssets, VisualKind,
};
use bevy::{
    ecs::system::SystemParam,
    platform::collections::HashMap,
    prelude::{Camera, Camera3d, Local, Query, Res, ResMut, With},
};
use chunk_pipeline::WorldStream;
use client_world::{BlockEntityKind, RopeKind};
use render_model::{
    DroppedItemBlock, DroppedItemCube, DroppedItemSprite, dropped_item::material_tile,
};
use {
    render_model::{
        ActorCullView, DroppedItemInstance, DroppedItemModel, DroppedItemShape, DynamicLightRun,
        ItemMeshVertex, MAX_ITEM_SPRITE_SIDE, TerrainItemInstance, TerrainItemTransition,
        dropped_item_transform, pack_overlay_rgba8, rope_color, rope_ribbon,
    },
    render_scene::{ChunkTextureAssets, DroppedItemRepublish, DroppedItemScene},
};

use client_ui::ui_runtime::presentation::UiPresentationRuntime;

mod dials;
mod lighting;
mod preparation;
mod source_cost;
use crate::actor_publication::carried_blocks::CarriedBlockId;
use crate::session_artwork::ItemArtwork;
mod special;
mod trims;
use preparation::DropPreparation;
pub(crate) use preparation::DroppedItemFrame;
use trims::{placed_trim_model, trimmed_model};

// Provisional world sizes and colours; each needs independent measurement.
const TNT_FLASH_OVERLAY: [f32; 4] = [1.0, 1.0, 1.0, 0.8];
const FISHING_SEGMENTS: usize = 16;
const FISHING_SAG_FRACTION: f32 = 0.1;
const FISHING_HALF_WIDTH: f32 = 0.006;
const LEAD_SEGMENTS: usize = 16;
const LEAD_SAG_FRACTION: f32 = 0.12;
const LEAD_HALF_WIDTH: f32 = 0.0125;
const GRASS_TINT_RGB: [u8; 3] = [0x79, 0xc0, 0x5a];
const FOLIAGE_TINT_RGB: [u8; 3] = [0x77, 0xab, 0x2f];
const WATER_TINT_RGB: [u8; 3] = [0x3f, 0x76, 0xe4];
/// Daylight scale until the celestial curve feeds world-space actors.
pub(super) const DAYLIGHT: f32 = 1.0;

mod cache;
use cache::{ModelCache, ModelKey};
mod publication;
use publication::{IdlePublication, cached_device_budget};

/// The 3d cameras whose jitter and subviews decide whether publication culls.
type PublicationCameras<'w, 's> = Query<
    'w,
    's,
    (
        &'static Camera,
        Option<&'static bevy::render::camera::TemporalJitter>,
    ),
    With<Camera3d>,
>;

#[derive(SystemParam)]
pub(super) struct DroppedItemPublisher<'w, 's> {
    scene: Option<ResMut<'w, DroppedItemScene>>,
    textures: Option<Res<'w, ChunkTextureAssets>>,
    block_entities: Option<Res<'w, render_scene::BlockEntitySceneResource>>,
    placements: Option<Res<'w, render_scene::StaticItemPlacementsResource>>,
    culled: preparation::HolderCulling<'w, 's>,
    cache: Local<'s, ModelCache>,
    scratch: Local<'s, PublishScratch>,
    device: Option<Res<'w, bevy::render::renderer::RenderDevice>>,
    cameras: PublicationCameras<'w, 's>,
}

/// Frame-local buffers kept between publications; every field is cleared before it is filled,
/// so only retained capacity carries over.
#[derive(Default)]
pub(crate) struct PublishScratch {
    instances: Vec<DroppedItemInstance>,
    terrain_instances: Vec<TerrainItemInstance>,
    lines: Vec<ItemMeshVertex>,
    /// Light runs over `lines`, one per rope.
    line_lights: Vec<DynamicLightRun>,
    /// The startup icon each static placement resolved during demand collection.
    placement_icons: Vec<Option<ui::IconRef>>,
    transitions: HashMap<i64, Vec<TerrainItemTransition>>,
    /// This frame's dropped-item views, block actors and ropes from the world authority;
    /// emptied again once published so no view outlives its frame.
    dropped: Vec<client_world::DroppedItemView>,
    candidates: Vec<client_world::BlockEntityCandidate>,
    ropes: Vec<client_world::RopeView>,
    idle: IdlePublication,
    /// The unspent budget for the render device it was read from, whose limits never change.
    device_budget: Option<(
        bevy::render::renderer::RenderDevice,
        render_model::dropped_item::ItemModelBudget,
    )>,
}

fn tint_rgba(flags: u32) -> u32 {
    let [r, g, b] = match flags & MATERIAL_FLAG_TINT_MASK {
        MATERIAL_FLAG_GRASS_TINT => GRASS_TINT_RGB,
        MATERIAL_FLAG_FOLIAGE_TINT => FOLIAGE_TINT_RGB,
        MATERIAL_FLAG_WATER_TINT => WATER_TINT_RGB,
        _ => [255; 3],
    };
    rope_color(r, g, b)
}

/// Resolves item blocks while keeping carried-sprite families off the placed-model path.
fn item_block_id(
    stream: &WorldStream,
    visual: ItemVisualRoute,
    identifier: Option<&str>,
    assets: Option<&RuntimeAssets>,
) -> Option<(NetworkIdMode, u32)> {
    let block = match visual {
        ItemVisualRoute::BlockItem(id) => Some((NetworkIdMode::Sequential, id.0)),
        ItemVisualRoute::RetainedBlock { block_runtime_id } => Some((
            stream.network_id_mode(),
            stream.resolve_block_network_id(u32::from_ne_bytes(block_runtime_id.to_ne_bytes())),
        )),
        _ => None,
    }?;
    if identifier.is_some_and(|identifier| {
        assets::facts::dropped_item_presentation(identifier)
            == assets::facts::DroppedItemPresentation::CarriedSprite
    }) {
        return None;
    }
    assets
        .is_none_or(|assets| assets.resolve(block.0, block.1).kind() != VisualKind::Cross)
        .then_some(block)
}

/// Resolves the stock carried visual after earlier artwork sources have been refused.
fn prepared_block_visual(
    block: Option<(NetworkIdMode, u32)>,
    assets: Option<&RuntimeAssets>,
) -> Option<u32> {
    let ((mode, id), assets) = block.zip(assets)?;
    match mode {
        NetworkIdMode::Sequential => Some(id),
        NetworkIdMode::Hashed => assets.sequential_id_for_hash(id),
    }
}

fn entity_block_id(
    stream: &WorldStream,
    kind: &BlockEntityKind,
) -> Option<(NetworkIdMode, u32, f32)> {
    match kind {
        BlockEntityKind::Falling { block_runtime_id } => Some((
            stream.network_id_mode(),
            stream.resolve_block_network_id(u32::from_ne_bytes(block_runtime_id.to_ne_bytes())),
            1.0,
        )),
        BlockEntityKind::PrimedTnt { visual } => match visual {
            ItemVisualRoute::BlockItem(id) => Some((NetworkIdMode::Sequential, id.0, 1.0)),
            _ => None,
        },
    }
}

/// Builds a unit cube from a cube-kind block's six face textures, or `None` for other kinds.
fn block_cube(assets: &RuntimeAssets, mode: NetworkIdMode, id: u32) -> Option<DroppedItemCube> {
    let block = assets.resolve(mode, id);
    if !block.is_known() || block.kind() != VisualKind::Cube {
        return None;
    }
    let mut tile_size = None;
    let mut faces: Vec<Arc<[u8]>> = Vec::with_capacity(6);
    let mut tints = [0_u32; 6];
    for (index, face) in BlockFace::ALL.into_iter().enumerate() {
        let material = assets.material(block.face(face).material_id());
        let page = assets
            .texture_pages()
            .get(material.texture.page() as usize)?;
        let mip = page.texture.mips.first()?;
        let size = mip.size;
        if size == 0 || size > MAX_ITEM_SPRITE_SIDE || *tile_size.get_or_insert(size) != size {
            return None;
        }
        let bytes = (size * size * 4) as usize;
        if bytes.checked_mul(BlockFace::ALL.len())? > assets::texture::policy::MAX_SUBSCRIBER_BYTES
        {
            return None;
        }
        let start = material.texture.layer() as usize * bytes;
        let texels = mip.rgba8.get(start..start + bytes)?;
        let (pixels, tint) = material_tile(texels, tint_rgba(material.flags), material.flags);
        faces.push(pixels);
        tints[index] = tint;
    }
    Some(DroppedItemCube {
        tile: tile_size?,
        faces: faces.try_into().ok()?,
        tints,
    })
}

fn block_template(
    assets: &RuntimeAssets,
    mode: NetworkIdMode,
    id: u32,
) -> Option<DroppedItemBlock> {
    let block = assets.resolve(mode, id);
    if !block.is_known() || !matches!(block.kind(), VisualKind::Model | VisualKind::Cross) {
        return None;
    }
    let template = assets::item_model_template(assets.model_templates(), block.model_template()?);
    template_model(assets, template, block.variant() & 3)
}

/// Retains the authored quads and pixels for a selected world or pot-content template.
fn template_model(
    assets: &RuntimeAssets,
    mut template_id: u32,
    rotation: u32,
) -> Option<DroppedItemBlock> {
    let mut quads = Vec::new();
    let mut materials = Vec::new();
    let mut material_indices = HashMap::new();
    let mut pixel_bytes = 0;
    loop {
        let template = assets.model_templates().get(template_id as usize)?;
        let first = template.quad_start as usize;
        for quad in assets
            .model_quads()
            .get(first..first + template.quad_count as usize)?
        {
            let mut quad = *quad;
            let material_index = if let Some(index) = material_indices.get(&quad.material) {
                *index
            } else {
                let material = assets.material(quad.material);
                let page = assets
                    .texture_pages()
                    .get(material.texture.page() as usize)?;
                let mip = page.texture.mips.first()?;
                let size = mip.size;
                if size == 0 || size > assets::MAX_TILE_SIZE {
                    return None;
                }
                let bytes = (size * size * 4) as usize;
                pixel_bytes += bytes;
                if pixel_bytes > assets::texture::policy::MAX_SUBSCRIBER_BYTES {
                    return None;
                }
                let first = material.texture.layer() as usize * bytes;
                let texels = mip.rgba8.get(first..first + bytes)?;
                let tint = tint_rgba(material.flags);
                let (rgba8, tint) = material_tile(texels, tint, material.flags);
                let index = materials.len() as u32;
                materials.push((
                    DroppedItemSprite {
                        width: size,
                        height: size,
                        rgba8,
                    },
                    tint,
                ));
                material_indices.insert(quad.material, index);
                index
            };
            let material = assets.material(quad.material);
            // A tilted face's code only names the block face nearest it; its corners shade it.
            let origin = quad.positions[0];
            let varies = |axis: usize| quad.positions.iter().any(|p| p[axis] != origin[axis]);
            if material.flags & MATERIAL_FLAG_NORMAL_DIMMING != 0 && (0..3).all(varies) {
                quad.flags &= !assets::MODEL_QUAD_FLAG_FACE_MASK;
            }
            let grid = assets.texture_source_grid(material.texture);
            for uv in &mut quad.uvs {
                *uv = uv.map(|axis| axis >> grid);
            }
            quad.material = material_index;
            quads.push(quad);
        }
        if template.flags & assets::MODEL_TEMPLATE_FLAG_COMPOUND_NEXT == 0 {
            break;
        }
        template_id = template_id.checked_add(1)?;
    }
    Some(DroppedItemBlock {
        materials: materials.into(),
        quads: quads.into(),
        rotation,
    })
}

impl DroppedItemPublisher<'_, '_> {
    /// Retains draws for multiple cameras, jitter or subviews absent from the publication view.
    fn frustum_for(
        cameras: &PublicationCameras<'_, '_>,
        view: Option<ActorCullView>,
    ) -> Option<render_model::dropped_item::DroppedItemFrustum> {
        preparation::publication_frustum(
            view,
            cameras
                .single()
                .is_ok_and(|(camera, jitter)| jitter.is_none() && camera.sub_camera_view.is_none()),
        )
    }

    /// Resolves a plant's separate potted geometry through the current terrain carrier.
    fn potted_model(cache: &mut ModelCache, assets: &RuntimeAssets, id: u32) -> Option<u32> {
        let template = assets.potted_model_template(NetworkIdMode::Sequential, id)?;
        cache.model(
            ModelKey::PottedBlock { id },
            || source_cost::template_cost(assets, template),
            || template_model(assets, template, 0).map(DroppedItemModel::Block),
        )
    }
    fn block_model(
        cache: &mut ModelCache,
        assets: &RuntimeAssets,
        mode: NetworkIdMode,
        id: u32,
    ) -> Option<u32> {
        let key = ModelKey::Block {
            hashed: mode == NetworkIdMode::Hashed,
            id,
        };
        cache.model(
            key,
            || source_cost::block_cost(assets, mode, id),
            || {
                block_cube(assets, mode, id)
                    .map(DroppedItemModel::Cube)
                    .or_else(|| block_template(assets, mode, id).map(DroppedItemModel::Block))
            },
        )
    }

    /// Resolves a sprite model, reusing its image and placement identity.
    fn icon_model(
        cache: &mut ModelCache,
        icons: &UiPresentationRuntime,
        identifier: &str,
        metadata: u32,
        native_drop: bool,
    ) -> Option<u32> {
        let icon = icons.item_icon(identifier, metadata)?;
        Self::resolved_icon_model(cache, icons, icon, native_drop, || {
            icon_sprite(icons, identifier, metadata, native_drop)
        })
    }

    /// Resolves the sprite model of an already looked-up `icon`; `build` produces its pixels
    /// from the same identifier and metadata only when the model is not resident.
    fn resolved_icon_model(
        cache: &mut ModelCache,
        icons: &UiPresentationRuntime,
        icon: ui::IconRef,
        native_drop: bool,
        build: impl FnOnce() -> Option<DroppedItemModel>,
    ) -> Option<u32> {
        cache.model(
            ModelKey::icon(icon, native_drop),
            || source_cost::icon_cost(icons, icon, native_drop),
            build,
        )
    }

    fn carried_block_model(
        cache: &mut ModelCache,
        icons: &UiPresentationRuntime,
        assets: &RuntimeAssets,
        mode: NetworkIdMode,
        id: u32,
    ) -> Option<u32> {
        let key = ModelKey::CarriedBlock {
            hashed: mode == NetworkIdMode::Hashed,
            id,
        };
        cache.model(
            key,
            || source_cost::carried_cost(icons, assets, mode, id),
            || {
                let block = assets.resolve(mode, id);
                if !block.is_known() {
                    return None;
                }
                let visual = match mode {
                    NetworkIdMode::Sequential => id,
                    NetworkIdMode::Hashed => assets.sequential_id_for_hash(id)?,
                };
                if block.kind() != VisualKind::Cube
                    && assets::gui_item::full_cube_model_quads(
                        assets,
                        assets::BlockVisualId(visual),
                    )
                    .is_none()
                {
                    return None;
                }
                let cube =
                    icons.carried_block_cube(visual, assets.provenance().source_manifest_sha256)?;
                Some(DroppedItemModel::Cube(cube))
            },
        )
    }

    /// Shares a session block's admitted geometry and artwork across static and dropped items.
    fn session_block_model(
        cache: &mut ModelCache,
        icons: &UiPresentationRuntime,
        identifier: &str,
        metadata: u32,
        sheet: ui::IconRef,
    ) -> Option<u32> {
        cache.model(
            ModelKey::session_block(sheet),
            || icons.session_block_cost(identifier, metadata, sheet),
            || icons.session_block_model(identifier, metadata, sheet),
        )
    }

    /// Tries admitted session artwork before carried geometry and the collected startup icon.
    fn placement_model(
        cache: &mut ModelCache,
        icons: &UiPresentationRuntime,
        assets: Option<&RuntimeAssets>,
        placement: &render_model::StaticItemPlacement,
        startup_icon: Option<ui::IconRef>,
    ) -> Option<u32> {
        if let Some(id) = placement.potted_block {
            let model = assets.and_then(|assets| Self::potted_model(cache, assets, id));
            return cache.count_item(model);
        }
        if placement.allow_block_models
            && placement.identifier.as_ref() == assets::gui_item::SHIELD_IDENTIFIER
            && let Some(artwork) = icons.world_shield_artwork(placement.shield_pattern.as_ref())
            && let Some((_, model)) = cache.shield_model(artwork)
        {
            return cache.count_item(Some(model));
        }
        cache.artwork(|cache, source| match source {
            ItemArtwork::SessionCube => {
                placement.allow_block_models.then_some(())?;
                let sheet = icons.session_block_sheet(&placement.identifier, placement.metadata)?;
                Self::session_block_model(
                    cache,
                    icons,
                    &placement.identifier,
                    placement.metadata,
                    sheet,
                )
            }
            ItemArtwork::SessionSprite => {
                icons.session_item_icon(&placement.identifier, placement.metadata)?;
                let icon = icons.item_icon(&placement.identifier, placement.metadata);
                icon.and_then(|icon| placed_trim_model(cache, icons, placement, icon))
                    .or_else(|| {
                        Self::icon_model(
                            cache,
                            icons,
                            &placement.identifier,
                            placement.metadata,
                            false,
                        )
                    })
            }
            ItemArtwork::StartupCube if placement.allow_block_models => Self::carried_block_model(
                cache,
                icons,
                assets?,
                NetworkIdMode::Sequential,
                placement.carried_block?.0,
            ),
            ItemArtwork::StartupCube => None,
            ItemArtwork::StartupSprite => {
                let icon = startup_icon?;
                placed_trim_model(cache, icons, placement, icon).or_else(|| {
                    Self::resolved_icon_model(cache, icons, icon, false, || {
                        resolved_icon_sprite(icons, icon, false)
                    })
                })
            }
        })
    }

    /// Admits dropped artwork before capturing the matching cube or sprite pose.
    fn dropped_model(
        cache: &mut ModelCache,
        icons: &UiPresentationRuntime,
        assets: Option<&RuntimeAssets>,
        held_models: Option<&render_model::block_entity::PreparedHeldBlockModels>,
        block_id: Option<(NetworkIdMode, u32)>,
        preparation: &DropPreparation<'_>,
    ) -> Option<preparation::PreparedDrop> {
        let view = preparation.view;
        let retained = view.item.identifier.as_ref()?;
        let identifier: &str = retained;
        if identifier == assets::gui_item::SHIELD_IDENTIFIER
            && let Some(artwork) = icons.world_shield_artwork(view.item.shield_pattern.as_ref())
            && let Some((key, model)) = cache.shield_model(artwork)
        {
            let prepared =
                preparation.model(cache, &key, DroppedItemShape::Shield, |_| Some(model));
            return cache.count_item(prepared);
        }
        let (icon_identifier, variant) = dropped_icon_key(icons, identifier, &view.item);
        cache.artwork(|cache, source| match source {
            ItemArtwork::SessionCube => {
                let sheet = icons.session_block_sheet(identifier, view.item.identity.metadata)?;
                preparation.model(
                    cache,
                    &ModelKey::session_block(sheet),
                    DroppedItemShape::Cube,
                    |cache| {
                        Self::session_block_model(
                            cache,
                            icons,
                            identifier,
                            view.item.identity.metadata,
                            sheet,
                        )
                    },
                )
            }
            ItemArtwork::SessionSprite | ItemArtwork::StartupSprite => {
                let icon = match source {
                    ItemArtwork::SessionSprite => icons.session_item_icon(icon_identifier, variant),
                    _ => icons.startup_item_icon(icon_identifier, variant),
                }?;
                if let Some(artwork) =
                    icons.world_trim_artwork(retained, icon, view.item.trim.as_ref(), true)
                {
                    let key = ModelKey::Trim(artwork.clone());
                    if let Some(prepared) =
                        preparation.model(cache, &key, DroppedItemShape::Sprite, |cache| {
                            trimmed_model(cache, icons, artwork)
                        })
                    {
                        return Some(prepared);
                    }
                }
                preparation.model(
                    cache,
                    &ModelKey::icon(icon, true),
                    DroppedItemShape::Sprite,
                    |cache| {
                        Self::resolved_icon_model(cache, icons, icon, true, || {
                            resolved_icon_sprite(icons, icon, true)
                        })
                    },
                )
            }
            ItemArtwork::StartupCube => {
                let special_identifier = if view.item.identity.block_runtime_id == 0 {
                    assets::facts::legacy_color_variant(identifier, view.item.identity.metadata)
                        .unwrap_or(identifier)
                } else {
                    identifier
                };
                if let Some((key, shape, model)) = special::model(held_models, special_identifier) {
                    let model = DroppedItemModel::Block(model.clone());
                    if let Some(prepared) = preparation.model(cache, &key, shape, |cache| {
                        cache.model(
                            key.clone(),
                            || render_model::dropped_item::ItemModelCost::from_model(&model),
                            || Some(model.clone()),
                        )
                    }) {
                        return Some(prepared);
                    }
                }
                let visual = prepared_block_visual(block_id, assets)?;
                if let Some(prepared) = preparation.model(
                    cache,
                    &ModelKey::PreparedBlock { id: visual },
                    DroppedItemShape::Cube,
                    |cache| cache.prepared_block(visual),
                ) {
                    return Some(prepared);
                }
                let ((mode, id), assets) = block_id.zip(assets)?;
                let hashed = mode == NetworkIdMode::Hashed;
                preparation
                    .model(
                        cache,
                        &ModelKey::CarriedBlock { hashed, id },
                        DroppedItemShape::Cube,
                        |cache| Self::carried_block_model(cache, icons, assets, mode, id),
                    )
                    .or_else(|| {
                        preparation.model(
                            cache,
                            &ModelKey::Block { hashed, id },
                            DroppedItemShape::Cube,
                            |cache| Self::block_model(cache, assets, mode, id),
                        )
                    })
            }
        })
    }

    /// Publishes sampled item and rope geometry for the current frame.
    pub(super) fn publish(
        &mut self,
        icons: Option<&UiPresentationRuntime>,
        stream: Option<&WorldStream>,
        collisions: Option<&dyn crate::observations::CollisionLookup>,
        camera: (Option<([f32; 3], f32)>, Option<ActorCullView>),
        frame: DroppedItemFrame<'_>,
        glint: (
            Option<render_model::EquipmentRaster>,
            render_model::ActorGlint,
        ),
    ) {
        let DroppedItemFrame {
            partial_tick,
            entity_distance,
            fishing_line_anchors,
            carried_blocks,
            prepared_blocks,
        } = frame;
        let (camera, cull_view) = camera;
        let (Some(mut scene), Some(icons)) =
            (self.scene.as_mut().map(DroppedItemRepublish::new), icons)
        else {
            return;
        };
        let Some(stream) = stream else {
            scene.clear();
            return;
        };
        let cache = &mut *self.cache;
        let PublishScratch {
            instances,
            terrain_instances,
            lines,
            line_lights,
            placement_icons,
            transitions,
            dropped,
            candidates,
            ropes,
            idle,
            device_budget,
        } = &mut *self.scratch;
        cache.sync(
            stream.authority().actor_session_id(),
            self.textures.as_ref().map(|textures| textures.identity()),
            icons.session_icon_generation(),
        );
        let world = self.textures.as_ref().map(|textures| textures.assets());
        cache.sync_prepared_blocks(
            prepared_blocks.filter(|source| world.is_some_and(|world| source.matches(world))),
        );
        let assets = world.map(Arc::as_ref);
        let held_models = self
            .block_entities
            .as_ref()
            .and_then(|scene| scene.0.held_models());
        stream.authority().dropped_items_into(partial_tick, dropped);
        preparation::apply_item_scales(dropped, icons.mod_ui().mod_presentation());
        let mut dial_models = dials::DialModels::default();
        let budget = match self.device.as_ref() {
            Some(device) => cached_device_budget(
                device_budget,
                device,
                |cached, device| cached.wgpu_device() == device.wgpu_device(),
                || {
                    let limits = device.limits();
                    render_model::dropped_item::ItemModelBudget::new(
                        assets::texture::policy::TexturePolicy::for_device(
                            limits.max_texture_dimension_2d,
                        ),
                        limits.max_texture_array_layers as usize,
                        limits.max_buffer_size,
                    )
                },
            ),
            None => {
                *device_budget = None;
                render_model::dropped_item::ItemModelBudget::default()
            }
        };
        cache.budget = budget;
        placement_icons.clear();
        if let Some(placements) = self.placements.as_ref() {
            placement_icons.extend(placements.0.0.iter().map(|placement| {
                placement
                    .potted_block
                    .is_none()
                    .then(|| icons.startup_item_icon(&placement.identifier, placement.metadata))
                    .flatten()
            }));
        }
        for view in dropped.iter() {
            if let Some(identifier) = view.item.identifier.as_ref() {
                dial_models.observe(icons, identifier, view.item.identity.metadata);
            }
        }
        stream
            .authority()
            .block_entity_candidates_into(partial_tick, candidates);
        if camera.is_some() {
            stream.authority().ropes_into(partial_tick, ropes);
        }
        let empty = dropped.is_empty() && candidates.is_empty() && carried_blocks.is_empty();
        let empty = empty && ropes.is_empty() && placement_icons.is_empty();
        let held = idle.holds((cache.revision, budget, glint.0.as_ref()), empty, &scene);
        #[cfg(not(any(test, debug_assertions)))]
        if held.is_some() {
            return;
        }
        // Built only for a frame that publishes: an idle frame needs no culling view.
        let frustum = Self::frustum_for(&self.cameras, cull_view);
        let start_revision = cache.revision;
        preparation::retain_lifetimes(cache, dropped);
        preparation::retain_near(dropped, cull_view, entity_distance);
        cache.prepare(|cache| {
            instances.clear();
            terrain_instances.clear();
            for view in dropped.iter() {
                let Some(identifier) = view.item.identifier.as_ref() else {
                    continue;
                };
                let block_id = item_block_id(stream, view.item.visual, Some(identifier), assets);
                let preparation = DropPreparation {
                    view,
                    native_origin: stream.authority().actor(view.runtime_id).map_or(
                        view.position,
                        |actor| {
                            let mut origin = actor.position;
                            origin[1] += protocol::ITEM_ACTOR_NETWORK_OFFSET;
                            origin
                        },
                    ),
                    camera,
                    frustum: frustum.as_ref(),
                };
                let prepared =
                    Self::dropped_model(cache, icons, assets, held_models, block_id, &preparation);
                if let Some(prepared) = prepared {
                    prepared.append(view, instances, |position| stream.light_level_at(position));
                }
            }

            // Static items share carried models and icon fallbacks with dropped items.
            if let Some(placements) = self.placements.as_ref() {
                let placed = placements.0.0.iter().zip(placement_icons.iter());
                for (index, (placement, &icon)) in placed.enumerate() {
                    let model = Self::placement_model(cache, icons, assets, placement, icon);
                    let Some(model) = model else {
                        continue;
                    };
                    if cache.is_planning()
                        || (self.culled.hides(index, cull_view) && cache.stays_in_holder(model))
                    {
                        continue;
                    }
                    let rows = special::held_rows(&cache.models[model as usize], placement);
                    let (block_level, sky_level) = placement.light.unwrap_or_else(|| {
                        stream.light_level_at([rows[0][3], rows[1][3], rows[2][3]])
                    });
                    instances.push(DroppedItemInstance {
                        model,
                        world_from_item: rows,
                        position_remainder: [0.0; 3],
                        block_level: u32::from(block_level),
                        sky_level: u32::from(sky_level),
                        overlay_rgba8: 0,
                        glint: false,
                    });
                }
            }

            if let Some(assets) = assets {
                if !cache.is_planning() {
                    transitions.clear();
                    for fence in stream.actor_block_sync_fences() {
                        transitions
                            .entry(fence.sync.actor_unique_id)
                            .or_default()
                            .push(TerrainItemTransition {
                                key: fence.key,
                                generation: fence.generation,
                                visible: fence.sync.message == 1,
                            });
                    }
                }
                for candidate in candidates.iter() {
                    let view = &candidate.view;
                    let Some((id_mode, id, base_scale)) = entity_block_id(stream, &view.kind)
                    else {
                        continue;
                    };
                    let model = Self::block_model(cache, assets, id_mode, id);
                    let Some(model) = cache.count_item(model) else {
                        continue;
                    };
                    if cache.is_planning() {
                        continue;
                    }
                    let light_position = lighting::block_entity_light_position(
                        stream,
                        collisions,
                        &view.kind,
                        view.center,
                    );
                    let (block_level, sky_level) = stream.light_level_at(light_position);
                    let instance = DroppedItemInstance {
                        model,
                        world_from_item: dropped_item_transform(
                            view.center,
                            0.0,
                            base_scale * view.scale,
                        ),
                        position_remainder: view.center_remainder,
                        block_level: u32::from(block_level),
                        sky_level: u32::from(sky_level),
                        overlay_rgba8: if view.flash {
                            pack_overlay_rgba8(TNT_FLASH_OVERLAY)
                        } else {
                            0
                        },
                        glint: false,
                    };
                    if matches!(view.kind, BlockEntityKind::Falling { .. }) {
                        terrain_instances.push(TerrainItemInstance {
                            instance,
                            visible: candidate.visible,
                            transitions: Arc::from(
                                transitions.remove(&candidate.unique_id).unwrap_or_default(),
                            ),
                        });
                    } else if candidate.visible {
                        instances.push(instance);
                    }
                }
                let air = stream.air_block_id();
                for carried in carried_blocks {
                    let (mode, id) = match carried.block {
                        CarriedBlockId::Wire(id) => {
                            let id = stream.resolve_block_network_id(id);
                            if id == air {
                                continue;
                            }
                            (stream.network_id_mode(), id)
                        }
                        CarriedBlockId::Pinned(state) => (NetworkIdMode::Sequential, state),
                    };
                    let model =
                        special::carried_block_model(cache, icons, assets, held_models, mode, id);
                    let Some(model) = cache.count_item(model) else {
                        continue;
                    };
                    if cache.is_planning() {
                        continue;
                    }
                    let (block_level, sky_level) = carried.light;
                    instances.push(DroppedItemInstance {
                        model,
                        world_from_item: carried.world_from_block,
                        position_remainder: carried.position_remainder,
                        block_level: u32::from(block_level),
                        sky_level: u32::from(sky_level),
                        overlay_rgba8: 0,
                        glint: false,
                    });
                }
            }
        });

        lines.clear();
        line_lights.clear();
        if let Some((camera, _)) = camera {
            for rope in ropes.iter() {
                let from = (rope.kind == RopeKind::FishingLine)
                    .then_some(rope.owner_runtime_id)
                    .flatten()
                    .and_then(|runtime_id| {
                        fishing_line_anchors
                            .iter()
                            .find(|anchor| anchor.runtime_id == runtime_id)
                            .map(|anchor| anchor.from)
                    })
                    .unwrap_or(rope.from);
                let length = from
                    .iter()
                    .zip(&rope.to)
                    .map(|(a, b)| (a - b) * (a - b))
                    .sum::<f32>()
                    .sqrt();
                let (segments, sag, half_width, color) = match rope.kind {
                    RopeKind::FishingLine => (
                        FISHING_SEGMENTS,
                        length * FISHING_SAG_FRACTION,
                        FISHING_HALF_WIDTH,
                        rope_color(0, 0, 0),
                    ),
                    RopeKind::Lead => (
                        LEAD_SEGMENTS,
                        length * LEAD_SAG_FRACTION,
                        LEAD_HALF_WIDTH,
                        rope_color(127, 96, 55),
                    ),
                };
                rope_ribbon(
                    from, rope.to, camera, segments, sag, half_width, color, lines,
                );
                let (block, sky) = stream.rope_light(rope);
                line_lights.push(DynamicLightRun {
                    end: lines.len() as u32,
                    block,
                    sky,
                });
            }
        }
        dial_models.warm(cache, icons);
        cache.finish_frame();
        scene.model_budget = Some(budget);
        scene.publish(
            cache.revision,
            Arc::clone(&cache.shared),
            instances,
            lines,
            line_lights,
            DAYLIGHT,
        );
        scene.set_glint(glint.0, glint.1.scroll());
        scene.publish_terrain_instances(stream.authority().actor_session_id(), terrain_instances);
        idle.record((start_revision, cache.revision), empty, &scene, held);
        dropped.clear();
        candidates.clear();
        ropes.clear();
    }
}

/// The longest side of an extruded item sprite on this device.
fn item_sprite_side() -> u32 {
    assets::texture::policy::device_policy()
        .max_side()
        .min(MAX_ITEM_SPRITE_SIDE)
}

/// Builds icon pixels lazily; unavailable sprites are retried on the next frame.
fn icon_sprite(
    icons: &UiPresentationRuntime,
    identifier: &str,
    metadata: u32,
    native_drop: bool,
) -> Option<DroppedItemModel> {
    resolved_icon_sprite(icons, icons.item_icon(identifier, metadata)?, native_drop)
}

/// Builds pixels for the exact session or startup icon selected by the fallback chain.
fn resolved_icon_sprite(
    icons: &UiPresentationRuntime,
    icon: ui::IconRef,
    native_drop: bool,
) -> Option<DroppedItemModel> {
    let pixels = icons.resolved_item_sprite(icon, item_sprite_side())?;
    let sprite = DroppedItemSprite {
        width: pixels.width,
        height: pixels.height,
        rgba8: Arc::from(pixels.rgba8),
    };
    Some(if native_drop {
        DroppedItemModel::NativeSprite(sprite)
    } else {
        DroppedItemModel::Sprite(sprite)
    })
}

/// The icon identity dropped `item` (with `identifier`) draws: a dial's current strip frame,
/// or its ordinary icon.
fn dropped_icon_key<'a>(
    icons: &UiPresentationRuntime,
    identifier: &'a str,
    item: &client_world::CanonicalItemStack,
) -> (&'a str, u32) {
    icons
        .dial_icon_key(identifier, item.identity.metadata)
        .unwrap_or_else(|| {
            UiPresentationRuntime::item_icon_key(
                identifier,
                item.identity.metadata,
                item.use_animation,
                item.charged_projectile_role,
                None,
            )
        })
}
#[cfg(test)]
#[path = "dropped_items/tests.rs"]
mod palette_tests;

//! Submission types and the scene that turns them into per-frame vertex buffers.

use std::sync::Arc;

use assets::block_entity_geometry::heads::HeadModel;

#[path = "scene/animated.rs"]
mod animated;
#[path = "scene/bounds.rs"]
mod bounds;
#[path = "scene/cache.rs"]
mod cache;
pub use animated::AnimatedRanges;
use animated::RebuiltLayout;
use bounds::GeometryBoxes;
pub use bounds::{WorldBox, beacon_beam_box, block_reach_box};
use cache::{CachedSubmission, PreviousFragments};

/// Retired arrays cover multiple draw layers and overlapping render frames.
type LayerBuffers = crate::FrameBuffers<BlockEntityVertex, 16>;

use super::{
    artwork::{BlockEntityArtworkPreparer, MAX_ATLAS_SIDE, PreparedBlockEntityArtwork},
    atlas::{AtlasRect, BlockEntityAtlas, DynamicCanvas, DynamicCells},
    banner::BannerModel,
    beam::BeaconModel,
    bed::BedModel,
    bell::BellModel,
    chalkboard::{ChalkboardModel, ChalkboardModels},
    chest::ChestModel,
    conduit::ConduitModel,
    crack::{CrackShape, emit_crack},
    crystal_beam::CrystalBeamModel,
    dragon_death::DragonDeathModel,
    frame::ItemFrameModel,
    heads::HeadModels,
    loyalty_rope::LoyaltyRopeModel,
    mesh::{BlockEntityVertex, MeshBuilder},
    piston::PistonArmModel,
    pot::DecoratedPotModel,
    shulker::ShulkerModel,
    sign::SignModel,
    skull::SkullModel,
    statue::StatueModel,
};

/// What one block entity draws.
#[derive(Clone, Debug, PartialEq)]
pub enum BlockEntityKind {
    Chest(ChestModel),
    Shulker(ShulkerModel),
    PistonArm(PistonArmModel),
    Skull(SkullModel),
    Banner(BannerModel),
    Bed(BedModel),
    Chalkboard(ChalkboardModel),
    Sign(SignModel),
    EnchantTable {
        book: super::book::BookPose,
    },
    /// The open book on a lectern; terrain draws the stand.
    Lectern {
        facing_yaw_degrees: f32,
    },
    Bell(BellModel),
    ItemFrame(ItemFrameModel),
    Conduit(ConduitModel),
    DecoratedPot(DecoratedPotModel),
    Beacon(BeaconModel),
    CrystalBeam(CrystalBeamModel),
    LoyaltyRope(LoyaltyRopeModel),
    DragonDeath(DragonDeathModel),
    Statue(StatueModel),
    EndPortal,
    EndGateway,
}

/// Blocks past its own block, on every side, that a block-anchored model may draw into.
pub const BLOCK_ENTITY_REACH_BLOCKS: i32 = 2;

impl BlockEntityKind {
    /// Whether it is a beam that may draw beyond [`BLOCK_ENTITY_REACH_BLOCKS`] of its block.
    #[must_use]
    pub const fn renders_globally(&self) -> bool {
        matches!(
            self,
            Self::Beacon(_) | Self::CrystalBeam(_) | Self::LoyaltyRope(_) | Self::DragonDeath(_)
        )
    }

    /// Whether actor-lit faces cull when they point away from the camera. Entity models whose
    /// layers overlap (heads, beds, books, piston arms and effects) need it; the other models
    /// draw both faces, which shader-pack block draws can reproduce.
    const fn culls_back_faces(&self) -> bool {
        match self {
            Self::Skull(_)
            | Self::Bed(_)
            | Self::Chalkboard(_)
            | Self::EnchantTable { .. }
            | Self::PistonArm(_)
            | Self::CrystalBeam(_)
            | Self::LoyaltyRope(_)
            | Self::DragonDeath(_) => true,
            Self::Chest(_)
            | Self::Shulker(_)
            | Self::Banner(_)
            | Self::Sign(_)
            | Self::Lectern { .. }
            | Self::Bell(_)
            | Self::ItemFrame(_)
            | Self::Conduit(_)
            | Self::DecoratedPot(_)
            | Self::Statue(_)
            | Self::Beacon(_)
            | Self::EndPortal
            | Self::EndGateway => false,
        }
    }

    /// Whether its mesh animates with [`SceneClock`] rather than only with its model.
    const fn is_clock_driven(&self) -> bool {
        matches!(
            self,
            Self::Banner(_) | Self::EnchantTable { .. } | Self::Conduit(_) | Self::Beacon(_)
        )
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct BlockEntitySubmission {
    pub block: [i32; 3],
    pub light: BlockEntityLight,
    pub kind: BlockEntityKind,
}

/// Scalar-lit legacy models or the native entity material's block/sky light coordinates.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum BlockEntityLight {
    /// Existing authored face shading and a combined linear multiplier.
    Scalar(f32),
    /// Native entity material: retained levels into the shared environment lightmap.
    Actor { block: u8, sky: u8 },
}

impl From<f32> for BlockEntityLight {
    fn from(value: f32) -> Self {
        Self::Scalar(value)
    }
}

impl BlockEntityLight {
    /// Configures the following quads' lighting; `culled` actor-lit faces cull from behind.
    fn apply(self, builder: &mut MeshBuilder, culled: bool) {
        (builder.light, builder.actor_light, builder.cull_back_faces) = match self {
            Self::Scalar(value) => (value.clamp(0.0, 1.0), 0, false),
            Self::Actor { block, sky } => (1.0, crate::pack_actor_light(block, sky), culled),
        };
    }
}

/// A block with a break-crack overlay at destroy stage `stage` (`0..=9`).
#[derive(Clone, Debug, PartialEq)]
pub struct CrackInstance {
    pub block: [i32; 3],
    pub stage: u8,
    pub shape: CrackShape,
}

/// Animation time and the position texture scrolls are measured against.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct SceneClock {
    /// Game ticks including the partial tick.
    pub ticks: f64,
}

/// Extracted per-frame draw data; textured models require an installed atlas.
#[derive(Clone, Debug, Default)]

pub struct BlockEntityFrame {
    pub revision: u64,
    pub atlas: Option<Arc<BlockEntityAtlasImage>>,
    pub dynamic_revision: u64,
    pub animated: Option<Arc<AnimatedRanges>>,
    /// Maps and texts drawn in the atlas rows below the static ones.
    pub canvases: Arc<[DynamicCanvas]>,
    pub solid: Arc<[BlockEntityVertex]>,
    pub decal: Arc<[BlockEntityVertex]>,
    pub overlay: Arc<[BlockEntityVertex]>,
    pub crack: Arc<[BlockEntityVertex]>,
    pub portal: Arc<[BlockEntityVertex]>,
    pub additive: Arc<[BlockEntityVertex]>,
    /// Normalized star texture bounds; wrapping happens within this atlas placement.
    pub portal_star_rect: [f32; 4],
    pub portal_time_seconds: f32,
}

/// Static atlas pixels plus dimensions for GPU upload; a new size means a new texture.
#[derive(Debug)]
pub struct BlockEntityAtlasImage {
    pub identity: [u8; 32],
    pub size: [u32; 2],
    pub static_height: u32,
    pub static_rgba8: Arc<[u8]>,
}

impl BlockEntityAtlasImage {
    fn of(atlas: &BlockEntityAtlas) -> Self {
        Self {
            identity: atlas.identity(),
            size: atlas.size(),
            static_height: atlas.static_height(),
            static_rgba8: Arc::clone(atlas.static_rgba8()),
        }
    }
}

#[derive(Debug, Default)]
pub struct BlockEntityScene {
    atlas: Option<Arc<BlockEntityAtlas>>,
    image: Option<Arc<BlockEntityAtlasImage>>,
    prepared: Option<PreparedBlockEntityArtwork>,
    text: Option<DynamicCells>,
    frame: BlockEntityFrame,
    heads: HeadModels,
    bed: Option<HeadModel>,
    chalkboards: Arc<ChalkboardModels>,
    /// Boxes of `heads`, `bed` and `chalkboards`, which decide what may be culled.
    boxes: GeometryBoxes,
    rejected_quads: u64,
    /// Layout of the current frame's last full rebuild, reused while only clock-driven kinds move.
    reusable: Option<RebuiltLayout>,
    /// Static geometry in the last frame's submission order; see [`PreviousFragments`].
    cached_submissions: Vec<Option<Box<CachedSubmission>>>,
    /// An emptied fragment list kept so each rebuild reuses its allocation.
    spare_submissions: Vec<Option<Box<CachedSubmission>>>,
    /// Layer buffers kept between rebuilds; each frame copies them into its shared layers.
    mesh: Option<MeshBuilder>,
    /// Immutable layer arrays available again after their last reader releases them.
    buffers: LayerBuffers,
    #[cfg(test)]
    static_rebuilds: usize,
}

impl BlockEntityScene {
    /// Returns the artwork preparer for a join or reload worker.
    pub fn artwork_preparer(&self) -> BlockEntityArtworkPreparer {
        BlockEntityArtworkPreparer::new(&[])
            .with_heads(self.heads.clone())
            .with_chalkboards(self.chalkboards.clone())
    }

    /// Shares the installed static artwork as the startup fallback for pack workers.
    pub fn prepared_artwork(&self) -> Option<PreparedBlockEntityArtwork> {
        self.prepared.clone()
    }

    /// Borrows the static held models prepared with the accepted artwork, without frame copies.
    pub fn held_models(&self) -> Option<&super::held::PreparedHeldBlockModels> {
        self.prepared
            .as_ref()
            .map(PreparedBlockEntityArtwork::held_models)
    }

    /// Prepares and installs startup artwork; runtime workers use [`Self::install_prepared_assets`].
    pub fn install_assets(&mut self, assets: &assets::RuntimeBlockEntityAssets) {
        if let Some(prepared) = self.artwork_preparer().prepare(assets) {
            self.install_prepared_assets(&prepared);
        }
    }

    /// Installs worker-built artwork for a new session, clearing cached sign and map canvases.
    pub fn install_prepared_assets(&mut self, artwork: &PreparedBlockEntityArtwork) {
        if let Some(text) = self.text.as_mut() {
            text.reset(artwork.atlas.size()[0])
                .expect("prepared artwork admits dynamic atlas rows");
        }
        assert!(self.reload_prepared_assets(artwork));
    }

    /// Prepares artwork on the caller; runtime reloads use [`Self::reload_prepared_assets`].
    /// Returns false if preparation or publication cannot fit the atlas.
    #[must_use]
    pub fn reload_assets(&mut self, assets: &assets::RuntimeBlockEntityAssets) -> bool {
        self.artwork_preparer()
            .prepare(assets)
            .is_some_and(|prepared| self.reload_prepared_assets(&prepared))
    }

    /// Publishes shared static pixels and invalidates meshes while retaining dynamic canvases.
    /// Returns false without changing the scene if cached pages or text headroom do not fit.
    #[must_use]
    pub fn reload_prepared_assets(&mut self, artwork: &PreparedBlockEntityArtwork) -> bool {
        let mut atlas = artwork.atlas.clone();
        let text = self.text.get_or_insert_with(|| {
            DynamicCells::new(atlas.size()[0]).expect("prepared artwork admits dynamic atlas rows")
        });
        if text
            .set_height_limit(MAX_ATLAS_SIDE - atlas.static_height())
            .is_none()
        {
            tracing::warn!(
                "block-entity artwork reload cannot retain canvas pages and text capacity"
            );
            return false;
        }
        atlas.set_layout(text.layout());
        self.prepared = Some(artwork.clone());
        self.chalkboards = artwork.chalkboards.clone();
        self.measure_geometry();
        self.image = Some(Arc::new(BlockEntityAtlasImage::of(&atlas)));
        self.atlas = Some(Arc::new(atlas));
        self.frame = BlockEntityFrame {
            revision: self.frame.revision,
            dynamic_revision: self.frame.dynamic_revision,
            ..Default::default()
        };
        self.reusable = None;
        self.cached_submissions.clear();
        true
    }

    /// Builds block models from the entity catalog's geometry.
    pub fn install_entity_assets(&mut self, assets: &assets::RuntimeEntityAssets) {
        self.heads = HeadModels::from_assets(assets);
        self.chalkboards = Arc::new(ChalkboardModels::from_assets(assets));
        self.prepared = self.prepared.as_ref().map(|prepared| {
            self.artwork_preparer()
                .with_chalkboard_assets(&prepared.with_heads(&self.heads), None)
        });
        self.bed = assets
            .geometries()
            .iter()
            .find(|geometry| geometry.identifier.as_ref() == assets::BED_GEOMETRY_IDENTIFIER)
            .and_then(|geometry| HeadModel::build_tree(geometry, None, 1.0, false));
        self.measure_geometry();
        self.reusable = None;
        self.cached_submissions.clear();
    }

    #[must_use]
    pub const fn has_assets(&self) -> bool {
        self.atlas.is_some()
    }

    #[must_use]
    pub fn atlas(&self) -> Option<&Arc<BlockEntityAtlas>> {
        self.atlas.as_ref()
    }

    #[must_use]
    pub const fn rejected_quads(&self) -> u64 {
        self.rejected_quads
    }

    /// The atlas rect of the text canvas for `key`, rasterizing `make` on a miss.
    pub fn text_rect(&mut self, key: u64, make: impl FnOnce() -> Vec<u8>) -> Option<AtlasRect> {
        let slot = self.text.as_mut()?.text_slot(key, make);
        self.sync_canvas_layout();
        self.atlas.as_ref()?.text_cell(slot?)
    }

    /// The atlas rect of the 128x128 map canvas for `key`, rasterizing `make` on a miss.
    pub fn map_rect(&mut self, key: u64, make: impl FnOnce() -> Vec<u8>) -> Option<AtlasRect> {
        let slot = self.text.as_mut()?.map_slot(key, make);
        self.sync_canvas_layout();
        self.atlas.as_ref()?.map_cell(slot?)
    }

    /// A taller atlas changes normalized UVs, while append-only pages preserve pixel rects.
    fn sync_canvas_layout(&mut self) {
        let (Some(text), Some(atlas)) = (self.text.as_ref(), self.atlas.as_mut()) else {
            return;
        };
        if atlas.layout() != text.layout() {
            Arc::make_mut(atlas).set_layout(text.layout());
            self.image = Some(Arc::new(BlockEntityAtlasImage::of(atlas)));
            self.reusable = None;
            self.cached_submissions.clear();
        }
    }

    pub fn update(
        &mut self,
        clock: SceneClock,
        cracks: &[CrackInstance],
        submissions: &[BlockEntitySubmission],
    ) -> &BlockEntityFrame {
        // This frame's text and map rects are all requested before its update.
        if let (Some(text), Some(atlas)) = (self.text.as_mut(), self.atlas.as_ref()) {
            text.protect_visible(atlas.static_height(), submissions);
            text.begin_frame();
        }
        let (Some(atlas), Some(text)) = (self.atlas.as_ref(), self.text.as_ref()) else {
            return self.update_untextured(submissions);
        };
        self.frame.portal_time_seconds =
            (clock.ticks / f64::from(simulation_clock::TICKS_PER_SECOND)) as f32;
        self.frame.portal_star_rect = super::portal::star_rect(atlas);
        let builder = self
            .mesh
            .get_or_insert_with(|| MeshBuilder::new(atlas.size()));
        if self.frame.dynamic_revision == text.revision()
            && let Some(layout) = &self.reusable
            && layout.matches(cracks, submissions, &self.cached_submissions)
        {
            // Rebuilding would emit the same vertices; keeping the revision spares the GPU upload.
            if layout.is_static() {
                return &self.frame;
            }
            builder.reset(atlas.size());
            if self.rejected_quads == 0
                && layout.emit_animated(builder, submissions, |builder, submission| {
                    emit_submission(
                        builder,
                        atlas,
                        (&self.heads, self.bed.as_ref(), &self.chalkboards),
                        submission,
                        clock,
                    );
                })
            {
                layout.publish(&mut self.frame, builder, &mut self.buffers);
                self.frame.revision = self.frame.revision.wrapping_add(1);
                return &self.frame;
            }
        }
        let mut layout = self.reusable.take().unwrap_or_default();
        layout.restart(cracks);
        builder.reset(atlas.size());
        let mut previous_fragments = PreviousFragments::new(std::mem::replace(
            &mut self.cached_submissions,
            std::mem::take(&mut self.spare_submissions),
        ));
        for (index, submission) in submissions.iter().enumerate() {
            let is_static = !submission.kind.is_clock_driven();
            if is_static
                && let Some(previous) = previous_fragments.take(submission)
                && previous.fits(builder)
            {
                previous.append_to(builder);
                self.cached_submissions.push(Some(previous));
                continue;
            }
            let start = cache::vertex_counts(builder);
            let rejected_before = builder.rejected_quads;
            submission
                .light
                .apply(builder, submission.kind.culls_back_faces());
            emit_submission(
                builder,
                atlas,
                (&self.heads, self.bed.as_ref(), &self.chalkboards),
                submission,
                clock,
            );
            if is_static {
                #[cfg(test)]
                {
                    self.static_rebuilds += 1;
                }
                self.cached_submissions
                    .push(Some(Box::new(CachedSubmission::capture(
                        submission,
                        start,
                        rejected_before,
                        builder,
                    ))));
            } else {
                layout.record_animated(index, start, builder);
            }
        }
        self.spare_submissions = previous_fragments.into_cleared_list();
        BlockEntityLight::Scalar(1.0).apply(builder, false);
        for crack in cracks {
            emit_crack(builder, atlas, crack);
        }
        self.rejected_quads = builder.rejected_quads;
        let dynamic_changed = self.frame.dynamic_revision != text.revision();
        self.frame = BlockEntityFrame {
            revision: self.frame.revision.wrapping_add(1),
            atlas: self.image.clone(),
            dynamic_revision: text.revision(),
            animated: layout.ranges(),
            canvases: if dynamic_changed || self.frame.atlas.is_none() {
                text.canvases()
            } else {
                Arc::clone(&self.frame.canvases)
            },
            solid: shared_layer(&self.frame.solid, &builder.solid, &mut self.buffers),
            decal: shared_layer(&self.frame.decal, &builder.decal, &mut self.buffers),
            overlay: shared_layer(&self.frame.overlay, &builder.overlay, &mut self.buffers),
            crack: shared_layer(&self.frame.crack, &builder.crack, &mut self.buffers),
            portal: shared_layer(&self.frame.portal, &builder.portal, &mut self.buffers),
            additive: shared_layer(&self.frame.additive, &builder.additive, &mut self.buffers),
            portal_star_rect: self.frame.portal_star_rect,
            portal_time_seconds: self.frame.portal_time_seconds,
        };
        self.reusable = Some(layout);
        &self.frame
    }

    #[must_use]
    pub const fn frame(&self) -> &BlockEntityFrame {
        &self.frame
    }

    fn update_untextured(&mut self, submissions: &[BlockEntitySubmission]) -> &BlockEntityFrame {
        let mut builder = MeshBuilder::new([1; 2]);
        for submission in submissions {
            if let BlockEntityKind::DragonDeath(model) = &submission.kind {
                submission
                    .light
                    .apply(&mut builder, submission.kind.culls_back_faces());
                super::dragon_death::emit(&mut builder, model);
            }
        }
        if builder.additive.as_slice() != self.frame.additive.as_ref() {
            self.frame = BlockEntityFrame {
                revision: self.frame.revision.wrapping_add(1),
                additive: builder.additive.into(),
                ..Default::default()
            };
        }
        self.rejected_quads = builder.rejected_quads;
        &self.frame
    }
}

/// `previous` itself when it holds exactly the bytes of `vertices`, so consumers that compare
/// allocations skip an unchanged layer; otherwise publishes a reusable exclusive array.
fn shared_layer(
    previous: &Arc<[BlockEntityVertex]>,
    vertices: &[BlockEntityVertex],
    buffers: &mut LayerBuffers,
) -> Arc<[BlockEntityVertex]> {
    if bytemuck::cast_slice::<_, u8>(previous) == bytemuck::cast_slice::<_, u8>(vertices) {
        Arc::clone(previous)
    } else {
        buffers
            .write(vertices.len(), |output| {
                output.copy_from_slice(vertices);
                Ok::<_, std::convert::Infallible>(())
            })
            .expect("infallible layer copy")
    }
}

#[cfg(test)]
#[path = "scene/cache_tests.rs"]
mod cache_tests;

#[cfg(test)]
#[path = "scene/skull_tests.rs"]
mod skull_tests;

#[cfg(test)]
#[path = "scene/reach_tests.rs"]
mod reach_tests;

#[cfg(test)]
#[path = "scene/canvas_tests.rs"]
mod canvas_tests;

fn emit_submission(
    builder: &mut MeshBuilder,
    atlas: &BlockEntityAtlas,
    (heads, bed, chalkboards): (&HeadModels, Option<&HeadModel>, &ChalkboardModels),
    submission: &BlockEntitySubmission,
    clock: SceneClock,
) {
    let block = submission.block;
    match &submission.kind {
        BlockEntityKind::Chest(model) => super::chest::emit(builder, atlas, block, model),
        BlockEntityKind::Shulker(model) => super::shulker::emit(builder, atlas, block, model),
        BlockEntityKind::PistonArm(model) => super::piston::emit(builder, atlas, block, model),
        BlockEntityKind::Skull(model) => super::skull::emit(builder, atlas, heads, block, model),
        BlockEntityKind::Banner(model) => super::banner::emit(builder, atlas, block, model, clock),
        BlockEntityKind::Bed(model) => super::bed::emit(builder, atlas, block, model, bed),
        BlockEntityKind::Chalkboard(model) => {
            super::chalkboard::emit(builder, atlas, chalkboards, block, model)
        }
        BlockEntityKind::Sign(model) => super::sign::emit(builder, block, model),
        BlockEntityKind::EnchantTable { book } => {
            super::book::emit_enchant_table(builder, atlas, block, *book);
        }
        BlockEntityKind::Lectern { facing_yaw_degrees } => {
            super::book::emit_lectern_book(builder, atlas, block, *facing_yaw_degrees);
        }
        BlockEntityKind::Bell(model) => super::bell::emit(builder, atlas, block, model),
        BlockEntityKind::ItemFrame(model) => super::frame::emit(builder, atlas, block, model),
        BlockEntityKind::Conduit(model) => {
            super::conduit::emit(builder, atlas, block, model, clock)
        }
        BlockEntityKind::DecoratedPot(model) => super::pot::emit(builder, atlas, block, model),
        BlockEntityKind::Beacon(model) => super::beam::emit(builder, atlas, block, model, clock),
        BlockEntityKind::CrystalBeam(model) => super::crystal_beam::emit(builder, atlas, model),
        BlockEntityKind::LoyaltyRope(model) => super::loyalty_rope::emit(builder, atlas, model),
        BlockEntityKind::DragonDeath(model) => super::dragon_death::emit(builder, model),
        BlockEntityKind::Statue(model) => super::statue::emit(builder, atlas, heads, block, model),
        BlockEntityKind::EndPortal => super::portal::emit(builder, atlas, block, false, clock),
        BlockEntityKind::EndGateway => super::portal::emit(builder, atlas, block, true, clock),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::block_entity::{
        BannerLayer, BannerMount, BellAttachment, HeldBlockEntity, MIN_DYNAMIC_ATLAS_WIDTH,
        chest::{ChestModel, ChestPair, ChestVariant},
        mesh::Facing,
    };

    /// Packs single-pixel tiles between transparent gutters, away from the atlas origin.
    fn colored_scene(tiles: &[(&str, [u8; 4])]) -> BlockEntityScene {
        let width = MIN_DYNAMIC_ATLAS_WIDTH;
        let mut pixels = vec![0; width as usize * 2 * 4];
        let mut placements = Vec::new();
        for (index, &(name, color)) in tiles.iter().enumerate() {
            let x = index as u32 * 2 + 1;
            let start = ((width + x) * 4) as usize;
            pixels[start..start + 4].copy_from_slice(&color);
            placements.push(assets::BlockEntityPlacement {
                name: name.into(),
                x,
                y: 1,
                width: 1,
                height: 1,
            });
        }
        placements.sort_by(|a, b| a.name.cmp(&b.name));
        let bytes =
            assets::encode_block_entity_catalog(b"{}", width, 2, &pixels, &placements).unwrap();
        let mut scene = BlockEntityScene::default();
        scene.install_assets(&assets::RuntimeBlockEntityAssets::decode(&bytes).unwrap());
        scene
    }

    /// Samples inside a face, away from tile boundaries.
    fn face_pixel(uvs: impl Iterator<Item = [f32; 2]>, size: [u32; 2], pixels: &[u8]) -> [u8; 4] {
        let center = uvs.map(glam::Vec2::from).sum::<glam::Vec2>() / 6.0;
        let [x, y] = (center * glam::Vec2::from(size.map(|v| v as f32)))
            .to_array()
            .map(|v| v as u32);
        let at = ((y * size[0] + x) * 4) as usize;
        pixels[at..at + 4].try_into().unwrap()
    }

    /// Checks the material inputs before the lightmap shades the model.
    fn check_artwork(
        frame: &BlockEntityFrame,
        vertices: &[BlockEntityVertex],
        pixel: [u8; 4],
        tint: [f32; 3],
    ) {
        let atlas = frame.atlas.as_ref().unwrap();
        assert!(!vertices.is_empty());
        for face in vertices.chunks(6) {
            let uvs = face.iter().map(|v| v.uv);
            assert_eq!(face_pixel(uvs, atlas.size, &atlas.static_rgba8), pixel);
            for v in face {
                assert_eq!(v.actor_light, crate::pack_actor_light(0, 0));
                assert_eq!(v.color[..3], tint);
                assert!(glam::Vec3::from(v.normal).is_normalized());
            }
        }
    }

    /// Zero light levels still use the environment lightmap and preserve the material tint.
    fn dark(kind: BlockEntityKind) -> BlockEntitySubmission {
        BlockEntitySubmission {
            block: [0; 3],
            light: BlockEntityLight::Actor { block: 0, sky: 0 },
            kind,
        }
    }

    #[test]
    fn pale_shulkers_and_bell_keep_their_own_artwork_in_darkness() {
        use assets::block_entity_geometry::{self as geometry, textures::AtlasTexture};
        let white = [240, 240, 240, 255];
        let silver = [150, 150, 140, 255];
        let gold = [255, 210, 60, 255];
        let mut scene = colored_scene(&[
            (&geometry::shulker_texture("white"), white),
            (&geometry::shulker_texture("silver"), silver),
            (AtlasTexture::EntityBellBell.path(), gold),
        ]);
        for (identifier, pixel) in [
            ("minecraft:white_shulker_box", white),
            ("minecraft:light_gray_shulker_box", silver),
        ] {
            let color = geometry::shulker_color_from_block_name(identifier).unwrap();
            let model = ShulkerModel {
                color,
                facing: 1,
                open: 0.0,
            };
            let frame = scene.update(
                SceneClock::default(),
                &[],
                &[dark(BlockEntityKind::Shulker(model))],
            );
            check_artwork(frame, &frame.solid, pixel, [1.0; 3]);
            let held = HeldBlockEntity::from_item(identifier).unwrap();
            let prepared = scene.held_models().unwrap();
            let (_, model) = prepared
                .models()
                .iter()
                .find(|(kind, _)| *kind == held)
                .unwrap();
            let raster = prepared.raster().unwrap();
            let size = [raster.width, raster.height].map(u32::from);
            assert!(!model.geometry.vertices.is_empty());
            for face in model.geometry.vertices.chunks(6) {
                let uvs = face.iter().map(|v| v.uv);
                assert_eq!(face_pixel(uvs, size, &raster.rgba8), pixel);
            }
        }
        let bell = BellModel {
            attachment: BellAttachment::Hanging,
            ring_direction: 0,
            seconds_since_ring: f32::INFINITY,
        };
        let frame = scene.update(
            SceneClock::default(),
            &[],
            &[dark(BlockEntityKind::Bell(bell))],
        );
        check_artwork(frame, &frame.solid, gold, [1.0; 3]);
    }

    #[test]
    fn banner_dyes_stay_in_order_on_the_cloth_before_translucent_terrain() {
        let border = assets::banner::pattern_by_code("bo").unwrap();
        let flow = assets::banner::pattern_by_code("flw").unwrap();
        let mut scene = colored_scene(&[
            (
                assets::block_entity_geometry::BANNER_TEXTURE.0,
                [220, 210, 200, 255],
            ),
            (border.path, [255, 255, 255, 175]),
            (flow.path, [128, 128, 128, 255]),
        ]);
        let layers = [(border, 1), (flow, 4)].map(|(pattern, dye)| BannerLayer {
            pattern: pattern.texture,
            color: assets::banner::color_unit(dye),
        });
        let banner = BannerModel {
            mount: BannerMount::Wall(Facing::North),
            base: assets::banner::color_unit(15),
            layers: layers.clone().into(),
        };
        let frame = scene.update(
            SceneClock::default(),
            &[],
            &[dark(BlockEntityKind::Banner(banner))],
        );
        assert!(
            frame.overlay.is_empty(),
            "patterns must precede translucent terrain"
        );
        let (first, second) = frame.decal.split_at(frame.decal.len() / 2);
        check_artwork(frame, first, [220, 210, 200, 175], layers[0].color);
        check_artwork(frame, second, [220, 210, 200, 128], layers[1].color);
    }

    fn scene_with_chest_and_crack_textures() -> BlockEntityScene {
        let placement =
            |name: &str, x: u32, width: u32, height: u32| assets::BlockEntityPlacement {
                name: name.into(),
                x,
                y: 0,
                width,
                height,
            };
        let bytes = assets::encode_block_entity_catalog(
            b"{}",
            MIN_DYNAMIC_ATLAS_WIDTH,
            64,
            &vec![255u8; MIN_DYNAMIC_ATLAS_WIDTH as usize * 64 * 4],
            &[
                placement("textures/entity/chest/normal", 0, 64, 64),
                placement("textures/environment/destroy_stage_0", 64, 16, 16),
            ],
        )
        .unwrap();
        let mut scene = BlockEntityScene::default();
        scene.install_assets(&assets::RuntimeBlockEntityAssets::decode(&bytes).unwrap());
        scene
    }

    #[test]
    fn chest_and_crack_fill_the_solid_and_crack_lists() {
        let mut scene = scene_with_chest_and_crack_textures();
        let chest = BlockEntitySubmission {
            block: [1, 2, 3],
            light: 1.0.into(),
            kind: BlockEntityKind::Chest(ChestModel {
                variant: ChestVariant::Normal,
                facing: Facing::North,
                pair: ChestPair::Single,
                lid: 0.0,
            }),
        };
        let crack = CrackInstance {
            block: [1, 2, 3],
            stage: 0,
            shape: CrackShape::Cube,
        };
        let frame = scene.update(SceneClock::default(), &[crack], &[chest]);
        // Body, lid and latch boxes: three boxes of six two-triangle faces.
        assert_eq!(frame.solid.len(), 3 * 6 * 6);
        assert_eq!(frame.crack.len(), 6 * 6);
        assert!(frame.overlay.is_empty());
        assert_eq!(frame.revision, 1);
        assert!(frame.atlas.is_some());
    }

    /// Static block entities must not re-mesh and re-upload every frame; changes still rebuild.
    #[test]
    fn unchanged_static_submissions_keep_the_frame_revision() {
        let mut scene = scene_with_chest_and_crack_textures();
        let chest = |lid: f32| BlockEntitySubmission {
            block: [1, 2, 3],
            light: 1.0.into(),
            kind: BlockEntityKind::Chest(ChestModel {
                variant: ChestVariant::Normal,
                facing: Facing::North,
                pair: ChestPair::Single,
                lid,
            }),
        };
        let first = scene
            .update(SceneClock::default(), &[], &[chest(0.0)])
            .clone();
        for tick in 1..100 {
            let clock = SceneClock {
                ticks: f64::from(tick),
            };
            let frame = scene.update(clock, &[], &[chest(0.0)]);
            assert_eq!(frame.revision, first.revision);
            assert!(Arc::ptr_eq(&frame.solid, &first.solid));
        }
        assert_eq!(
            scene
                .update(SceneClock::default(), &[], &[chest(0.5)])
                .revision,
            first.revision + 1
        );
        let portal = BlockEntitySubmission {
            block: [0; 3],
            light: 1.0.into(),
            kind: BlockEntityKind::EndPortal,
        };
        let animated = scene
            .update(SceneClock::default(), &[], std::slice::from_ref(&portal))
            .revision;
        assert_eq!(
            scene
                .update(SceneClock { ticks: 1.0 }, &[], &[portal])
                .revision,
            animated,
            "portal animation updates the shader clock without rebuilding geometry"
        );
        assert_eq!(
            scene.frame.portal_time_seconds,
            1.0 / simulation_clock::TICKS_PER_SECOND as f32
        );
    }

    #[test]
    fn missing_textures_skip_a_model_without_failing_the_frame() {
        let mut scene = scene_with_chest_and_crack_textures();
        let frame = scene.update(
            SceneClock::default(),
            &[CrackInstance {
                block: [0; 3],
                stage: 7,
                shape: CrackShape::Cube,
            }],
            &[],
        );
        assert!(frame.crack.is_empty());
    }

    #[test]
    fn update_without_assets_keeps_the_empty_frame() {
        let mut scene = BlockEntityScene::default();
        let frame = scene.update(
            SceneClock::default(),
            &[CrackInstance {
                block: [0; 3],
                stage: 0,
                shape: CrackShape::Cube,
            }],
            &[],
        );
        assert_eq!(frame.revision, 0);
        assert!(
            frame.solid.is_empty()
                && frame.decal.is_empty()
                && frame.overlay.is_empty()
                && frame.crack.is_empty()
                && frame.portal.is_empty()
        );
        assert!(!scene.has_assets());
    }
}

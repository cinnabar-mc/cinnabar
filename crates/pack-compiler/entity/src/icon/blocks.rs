//! Block facts icon baking needs beyond the world carrier: registry families, the pack's carried
//! textures, and the canonical state an item is drawn from.
//!
//! Vanilla's item renderer draws a block item flat when it cannot tessellate
//! its shape, and then shows the carried icon face at the
//! block's variant.

use std::{borrow::Cow, path::Path, sync::Arc};

use assets::facts::pack::PackTexture;
use assets::registry::BlockTraits;
use assets::{
    AssetError, BlockFace, BlockFlags, BlockVisualId, IconSprite, ModelFamily, NetworkIdMode,
    RegistryRecord, RuntimeAssets, VisualKind, VisualSupport, read_registry_for_protocol,
};

use pack_compile_input::image::decode_texture;
use pack_compile_input::pack::{
    PackSources, read_pack_for_registry, resolve_carried_down_key, resolve_carried_face_key,
    resolve_carried_fallback_key, resolve_texture_key,
};
use pack_compile_input::static_texture_path;

/// Registry families whose vanilla block shapes render as flat item icons.
const FLAT_FAMILIES: [ModelFamily; 10] = [
    ModelFamily::Cross,
    ModelFamily::Rail,
    ModelFamily::Torch,
    ModelFamily::Lever,
    ModelFamily::Vine,
    ModelFamily::GlowLichen,
    ModelFamily::SculkVein,
    ModelFamily::Aquatic,
    ModelFamily::FlowerBed,
    ModelFamily::ResinClump,
];

/// Blocks whose vanilla block shape the item renderer cannot tessellate, so their items show
/// the carried texture flat: barrier and the light blocks.
const FLAT_TRAITS: BlockTraits = BlockTraits::INVISIBLE.union(BlockTraits::LIGHT_BLOCK);

type CompiledFace<'a> = dyn Fn(BlockVisualId, BlockFace) -> Option<([u32; 2], Box<[u8]>)> + 'a;

pub(super) struct IconBlocks {
    records: Box<[RegistryRecord]>,
    /// `None` when the pack lacks the block and terrain catalogs.
    pack: Option<PackSources>,
}

/// A resolved terrain destination retains its identity alongside the shared image source.
struct CarriedMaterial<'a> {
    key: Cow<'a, str>,
    path: &'a str,
    overlay: Option<&'a str>,
}

impl IconBlocks {
    /// The registry identifier of a compiled block visual.
    pub(super) fn name(&self, visual: BlockVisualId) -> Option<&str> {
        self.records
            .get(visual.0 as usize)
            .map(|record| record.name.as_ref())
    }

    /// Chest GUI faces are inventory terrain tiles even though the placed chest is entity-drawn.
    pub(super) fn inventory_cube_tiles(
        &self,
        root: &Path,
        visual: BlockVisualId,
    ) -> Result<Option<[IconSprite; 6]>, AssetError> {
        let renderer = assets::facts::BlockEntityFacts::pinned()
            .get(visual.0)
            .map(|backing| backing.entity.renderer);
        if !matches!(
            renderer,
            Some(
                assets::facts::BlockEntityRenderer::Chest
                    | assets::facts::BlockEntityRenderer::EnderChest
            )
        ) {
            return Ok(None);
        }
        self.tiles(root, visual, true, true, None)
    }

    pub(super) fn read(root: &Path) -> Result<Self, AssetError> {
        let records = read_registry_for_protocol(assets::pinned_block_registry_bytes(), 2259)?;
        let has_catalogs = root.join("blocks.json").is_file()
            && root.join("textures/terrain_texture.json").is_file();
        let pack = has_catalogs
            .then(|| read_pack_for_registry(root, &records))
            .transpose()?;
        Ok(Self { records, pack })
    }

    pub(super) fn is_flat(&self, world: &RuntimeAssets, visual: BlockVisualId) -> bool {
        let Some(record) = self.records.get(visual.0 as usize) else {
            return false;
        };
        let kind = world.resolve(NetworkIdMode::Sequential, visual.0).kind();
        assets::facts::block_render_fact(&record.name).kind
            == assets::facts::BlockRenderKind::LeafLitter
            || FLAT_FAMILIES.contains(&record.model_family)
            || record.traits.intersects(FLAT_TRAITS)
            || (kind == VisualKind::Cross && record.model_family != ModelFamily::Crop)
            || (matches!(
                record.model_family,
                ModelFamily::Unknown | ModelFamily::Pane
            ) && assets::facts::block_render_fact(&record.name).flat_icon)
    }

    /// Selects canonical carried model states for walls and directional blocks.
    pub(super) fn icon_state(&self, visual: BlockVisualId) -> BlockVisualId {
        let Some(record) = self.records.get(visual.0 as usize) else {
            return visual;
        };
        if record.model_family == ModelFamily::Torch
            && let Some(lit_name) = record.name.strip_prefix("minecraft:unlit_")
        {
            return self
                .records
                .iter()
                .find(|candidate| {
                    candidate.model_family == ModelFamily::Torch
                        && candidate.name.strip_prefix("minecraft:") == Some(lit_name)
                        && candidate.canonical_state == record.canonical_state
                })
                .map_or(visual, |candidate| BlockVisualId(candidate.sequential_id));
        }
        if pack_compile_input::lightning_rod::is_record(record) {
            return self
                .records
                .iter()
                .find(|candidate| {
                    candidate.name == record.name
                        && pack_compile_input::lightning_rod::state(candidate) == Some((1, 0))
                })
                .map_or(visual, |candidate| BlockVisualId(candidate.sequential_id));
        }
        if assets::facts::pack::face_slots(&record.name)
            == Some(assets::facts::pack::FaceSlots::Pumpkin)
        {
            return self
                .records
                .iter()
                .find(|candidate| {
                    candidate.name == record.name
                        && matches!(
                            candidate.property(assets::facts::BlockProperty::MinecraftCardinalDirection),
                            Some(assets::facts::StateValue::String(direction)) if direction.as_ref() == "south"
                        )
                })
                .map_or(visual, |candidate| BlockVisualId(candidate.sequential_id));
        }
        if record.model_family == ModelFamily::Button {
            // The base game's button UI shape is the unpressed plate on a west wall, which is the
            // world shape of the east-facing state.
            return self
                .records
                .iter()
                .find(|candidate| {
                    let Ok(state) =
                        serde_json::from_str::<serde_json::Value>(&candidate.canonical_state)
                    else {
                        return false;
                    };
                    use assets::facts::BlockProperty;
                    candidate.name == record.name
                        && state[BlockProperty::FacingDirection.name()]["value"] == 5
                        && state[BlockProperty::ButtonPressedBit.name()]["value"] == 0
                })
                .map_or(visual, |candidate| BlockVisualId(candidate.sequential_id));
        }
        if matches!(
            assets::facts::pack::face_slots(&record.name),
            Some(assets::facts::pack::FaceSlots::Pumpkin)
        ) {
            // The item routes to the north state, whose carved or lit face lands on the side the
            // GUI cube hides. The icon shows the placed south pose, with that face on the left.
            return self
                .records
                .iter()
                .filter(|candidate| candidate.name == record.name)
                .find(|candidate| {
                    let Ok(state) =
                        serde_json::from_str::<serde_json::Value>(&candidate.canonical_state)
                    else {
                        return false;
                    };
                    state[assets::facts::BlockProperty::MinecraftCardinalDirection.name()]["value"]
                        == "south"
                })
                .map_or(visual, |candidate| BlockVisualId(candidate.sequential_id));
        }
        if assets::facts::block_render_fact(&record.name).kind
            == assets::facts::BlockRenderKind::Lectern
        {
            // The stand turns its reading surface toward the viewer, like the placed south pose.
            return self
                .records
                .iter()
                .find(|candidate| {
                    let Ok(state) =
                        serde_json::from_str::<serde_json::Value>(&candidate.canonical_state)
                    else {
                        return false;
                    };
                    use assets::facts::BlockProperty;
                    candidate.name == record.name
                        && state[BlockProperty::MinecraftCardinalDirection.name()]["value"]
                            == "south"
                        && state[BlockProperty::PoweredBit.name()]["value"] == 0
                })
                .map_or(visual, |candidate| BlockVisualId(candidate.sequential_id));
        }
        let crafter = record.name.as_ref() == assets::facts::pack::PackBlock::Crafter.identifier();
        if crafter
            || assets::facts::block_render_fact(&record.name).kind
                == assets::facts::BlockRenderKind::Barrel
        {
            return self
                .records
                .iter()
                .find(|candidate| {
                    if candidate.name != record.name {
                        return false;
                    }
                    let Ok(state) =
                        serde_json::from_str::<serde_json::Value>(&candidate.canonical_state)
                    else {
                        return false;
                    };
                    use assets::facts::BlockProperty;
                    if crafter {
                        state[BlockProperty::Orientation.name()]["value"] == "south_up"
                            && state[BlockProperty::Crafting.name()]["value"] == 0
                            && state[BlockProperty::TriggeredBit.name()]["value"] == 0
                    } else {
                        state[BlockProperty::FacingDirection.name()]["value"] == 3
                            && state[BlockProperty::OpenBit.name()]["value"] == 0
                    }
                })
                .map_or(visual, |candidate| BlockVisualId(candidate.sequential_id));
        }
        if record.model_family != ModelFamily::Wall {
            return visual;
        }
        let wanted = |state: &str| {
            let Ok(state) = serde_json::from_str::<serde_json::Value>(state) else {
                return false;
            };
            let value = |key: &str| state.get(key).and_then(|entry| entry.get("value")).cloned();
            value(assets::facts::BlockProperty::WallPostBit.name()) == Some(1.into())
                && ["east", "west"].iter().all(|side| {
                    value(&format!("wall_connection_type_{side}")) == Some("short".into())
                })
                && ["north", "south"].iter().all(|side| {
                    value(&format!("wall_connection_type_{side}")) == Some("none".into())
                })
        };
        self.records
            .iter()
            .find(|candidate| candidate.name == record.name && wanted(&candidate.canonical_state))
            .map_or(visual, |candidate| BlockVisualId(candidate.sequential_id))
    }

    /// Full cube item geometry is independent of terrain occlusion, material and animation.
    pub(super) fn is_carried_cube(&self, world: &RuntimeAssets, visual: BlockVisualId) -> bool {
        let block = world.resolve(NetworkIdMode::Sequential, visual.0);
        if !block.is_known() {
            return false;
        }
        let record = self.records.get(visual.0 as usize);
        // A piston's item is a full cube, although its exact world body is cropped.
        if record.is_some_and(|record| {
            record
                .traits
                .contains(BlockTraits::PISTON | BlockTraits::BODY_RELATIVE_FACING)
        }) {
            return true;
        }
        if block.support() == VisualSupport::VanillaFallback
            && record.is_some_and(|record| {
                record.name.as_ref() == assets::facts::pack::PackBlock::Crafter.identifier()
                    || record.name.as_ref() == assets::facts::pack::PackBlock::Observer.identifier()
            })
        {
            return true;
        }
        if block.support() != VisualSupport::Exact {
            return false;
        }
        match block.kind() {
            VisualKind::Cube => block.flags().contains(BlockFlags::CUBE_GEOMETRY),
            VisualKind::Model => {
                assets::gui_item::full_cube_model_quads(world, visual).is_some()
                    || block
                        .model_template()
                        .and_then(|id| world.model_templates().get(id as usize))
                        .is_some_and(|template| {
                            template.flags & assets::MODEL_TEMPLATE_FLAG_TRANSPARENT_CUBE != 0
                        })
            }
            _ => false,
        }
    }

    /// A cube defaults to its ordinary pack faces when it has no carried override.
    pub(super) fn carried_cube_tiles(
        &self,
        root: &Path,
        visual: BlockVisualId,
        compiled: Option<&CompiledFace<'_>>,
    ) -> Result<Option<[IconSprite; 6]>, AssetError> {
        self.tiles(root, self.icon_state(visual), true, true, compiled)
    }

    /// Loads cube artwork for the GUI independently of the held sheet.
    pub(super) fn gui_cube_tiles(
        &self,
        root: &Path,
        visual: BlockVisualId,
    ) -> Result<Option<[IconSprite; 6]>, AssetError> {
        let Some(record) = self.records.get(visual.0 as usize) else {
            return Ok(None);
        };
        let bookshelf =
            record.name.as_ref() == assets::facts::pack::PackBlock::ChiseledBookshelf.identifier();
        if !bookshelf
            && assets::facts::pack::face_slots(&record.name)
                != Some(assets::facts::pack::FaceSlots::Pumpkin)
        {
            return Ok(None);
        }
        let Some(pack) = self.pack.as_ref() else {
            return Ok(None);
        };
        let mut tiles = Vec::with_capacity(BlockFace::ALL.len());
        for face in BlockFace::ALL {
            let source_face = if bookshelf {
                match face {
                    BlockFace::North => BlockFace::South,
                    BlockFace::South => BlockFace::North,
                    BlockFace::West => BlockFace::East,
                    BlockFace::East => BlockFace::West,
                    BlockFace::Up | BlockFace::Down => face,
                }
            } else {
                face
            };
            let Some(key) = resolve_carried_face_key(&pack.blocks, record, source_face)
                .map(String::into_boxed_str)
                .or_else(|| resolve_carried_fallback_key(&pack.blocks, record, source_face))
            else {
                return Ok(None);
            };
            let Some((path, overlay)) = pack.terrain.get_carried_for_record(&key, record) else {
                return Ok(None);
            };
            let Some(tile) = super::carried::tile(root, path, overlay, false)? else {
                return Ok(None);
            };
            tiles.push(tile);
        }
        Ok(tiles.try_into().ok())
    }

    /// Resolves explicit carried faces for shapes whose world model cannot supply an icon.
    pub(super) fn carried_tiles(
        &self,
        root: &Path,
        visual: BlockVisualId,
    ) -> Result<Option<[IconSprite; 6]>, AssetError> {
        self.tiles(root, visual, false, true, None)
    }

    /// Resolves the placed face artwork without replacing it with carried-only attachments.
    pub(super) fn terrain_tiles(
        &self,
        root: &Path,
        visual: BlockVisualId,
    ) -> Result<Option<[IconSprite; 6]>, AssetError> {
        self.tiles(root, visual, true, false, None)
    }

    fn tiles(
        &self,
        root: &Path,
        visual: BlockVisualId,
        world_fallback: bool,
        carried: bool,
        compiled: Option<&CompiledFace<'_>>,
    ) -> Result<Option<[IconSprite; 6]>, AssetError> {
        let (Some(pack), Some(record)) = (self.pack.as_ref(), self.records.get(visual.0 as usize))
        else {
            return Ok(None);
        };
        let mut tiles = Vec::with_capacity(BlockFace::ALL.len());
        for face in BlockFace::ALL {
            let (source_face, flip) = if carried
                && assets::facts::block_render_fact(&record.name).kind
                    == assets::facts::BlockRenderKind::Barrel
            {
                let Some(assets::facts::StateValue::Int(direction)) =
                    record.property(assets::facts::BlockProperty::FacingDirection)
                else {
                    return Ok(None);
                };
                let Some(transform) = usize::try_from(*direction).ok().and_then(|direction| {
                    pack_compile_input::barrel::face_transform(face, direction)
                }) else {
                    return Ok(None);
                };
                transform
            } else if carried
                && record.name.as_ref() == assets::facts::pack::PackBlock::Observer.identifier()
            {
                // The base game's observer item draws its default state turned south, whose
                // south face shows the authored north slot and whose north face the south slot.
                match face {
                    BlockFace::North => (BlockFace::South, 0),
                    BlockFace::South => (BlockFace::North, 0),
                    _ => (face, 0),
                }
            } else if record.name.as_ref() == assets::facts::pack::PackBlock::Crafter.identifier() {
                // The inventory pose faces south with its top upright.
                match face {
                    BlockFace::Down => (face, 3),
                    BlockFace::Up => (face, 0),
                    BlockFace::West => (BlockFace::East, 0),
                    BlockFace::East => (BlockFace::West, 0),
                    BlockFace::North => (BlockFace::South, 0),
                    BlockFace::South => (BlockFace::North, 0),
                }
            } else {
                (face, 0)
            };
            let world = resolve_texture_key(&pack.blocks, record, source_face).key;
            let variant = world
                .as_ref()
                .and_then(|key| pack.terrain.get_for_model_record(key, record))
                .map_or(0, |(_, variant)| variant as usize);
            let Some(key) = carried
                .then(|| resolve_carried_face_key(&pack.blocks, record, source_face))
                .flatten()
                .map(String::into_boxed_str)
                .or_else(|| {
                    if !world_fallback {
                        return None;
                    }
                    if matches!(
                        assets::facts::block_render_fact(&record.name).kind,
                        assets::facts::BlockRenderKind::Furnace
                            | assets::facts::BlockRenderKind::LitFurnace
                    ) {
                        resolve_carried_fallback_key(&pack.blocks, record, face)
                    } else {
                        world
                    }
                })
            else {
                return Ok(None);
            };
            // Behavior-only materials live in the compiled world, outside blocks.json.
            if key.as_ref() == pack_compile_input::pack::MISSING_TILE_TEXTURE_KEY
                && let Some(texels) = compiled
                && resolve_carried_fallback_key(&pack.blocks, record, source_face).is_none()
                && resolve_carried_face_key(&pack.blocks, record, source_face).is_none()
                && let Some(([width, height], pixels)) = texels(visual, face)
                && width == height
            {
                tiles.push(IconSprite {
                    width: assets::BLOCK_ITEM_FACE_SIDE,
                    height: assets::BLOCK_ITEM_FACE_SIDE,
                    rgba8: Arc::from(pack_compile_input::image::normalize_texture_tile(
                        pixels,
                        width,
                        &record.name,
                    )?),
                });
                continue;
            }
            let Some((path, overlay)) = pack.terrain.get_clamped_carried(&key, variant) else {
                return Ok(None);
            };
            let tile = if carried {
                super::carried::tile(
                    root,
                    path,
                    overlay,
                    pack_compile_input::respawn_anchor::is_record(record),
                )?
            } else {
                super::carried::model_tile(self, root, &key, path, overlay)?
            };
            let Some(tile) = tile else {
                return Ok(None);
            };
            tiles.push(super::carried::flip(tile, flip)?);
        }
        Ok(tiles.try_into().ok())
    }

    /// Retains flat pane artwork as a fallback for carried models.
    pub(super) fn held_texture_path(&self, visual: BlockVisualId) -> Option<Box<str>> {
        if self.records.get(visual.0 as usize)?.model_family != ModelFamily::Pane {
            return None;
        }
        self.texture_path(visual)
    }

    /// The pack path of `visual`'s flat icon; `None` when absent, tinted, or unresolvable.
    pub(super) fn texture_path(&self, visual: BlockVisualId) -> Option<Box<str>> {
        let material = self.carried_material(self.icon_state(visual), None)?;
        material.overlay.is_none().then(|| material.path.into())
    }

    /// Loads carried model artwork with its declared animation frame and overlay tint.
    pub(super) fn carried_model_tile(
        &self,
        root: &Path,
        visual: BlockVisualId,
    ) -> Result<Option<IconSprite>, AssetError> {
        let Some(material) = self.carried_material(visual, None) else {
            return Ok(None);
        };
        super::carried::model_tile(self, root, &material.key, material.path, material.overlay)
    }

    /// Selects an attachment face or the item's carried icon face at its world variant.
    fn carried_material(
        &self,
        visual: BlockVisualId,
        face: Option<BlockFace>,
    ) -> Option<CarriedMaterial<'_>> {
        let pack = self.pack.as_ref()?;
        let record = self.records.get(visual.0 as usize)?;
        let icon_face = if assets::facts::block_render_fact(&record.name).kind
            == assets::facts::BlockRenderKind::TripwireHook
            || record.traits.contains(BlockTraits::DRIPSTONE_OFFSET)
            || [
                assets::facts::BlockProperty::TwistingVinesAge,
                assets::facts::BlockProperty::WeepingVinesAge,
            ]
            .iter()
            .any(|property| record.property(*property).is_some())
        {
            BlockFace::North
        } else {
            BlockFace::Down
        };
        let key = match face {
            Some(face) => resolve_carried_face_key(&pack.blocks, record, face)?.into(),
            None if icon_face != BlockFace::Down => {
                resolve_carried_face_key(&pack.blocks, record, icon_face)
                    .or_else(|| {
                        resolve_carried_fallback_key(&pack.blocks, record, icon_face)
                            .map(String::from)
                    })?
                    .into()
            }
            None => resolve_carried_down_key(&pack.blocks, record).or_else(|| {
                resolve_texture_key(&pack.blocks, record, icon_face)
                    .key
                    .map(|key| Cow::Owned(key.into_string()))
            })?,
        };
        let key = if pack.terrain.get(&key).is_some() {
            key
        } else {
            PackTexture::Missing.key().into()
        };
        // The world key's variant stands in for the block's variant.
        let variant = resolve_texture_key(&pack.blocks, record, face.unwrap_or(icon_face))
            .key
            .and_then(|world| pack.terrain.get_for_model_record(&world, record))
            .map_or(0, |(_, variant)| variant as usize);
        let (path, overlay) = pack.terrain.get_clamped_carried(&key, variant)?;
        Some(CarriedMaterial { key, path, overlay })
    }

    /// Loads one explicitly carried attachment with its animation frame and overlay tint.
    pub(super) fn attachment_tile(
        &self,
        root: &Path,
        visual: BlockVisualId,
        face: BlockFace,
    ) -> Result<Option<IconSprite>, AssetError> {
        let Some(material) = self.carried_material(visual, Some(face)) else {
            return Ok(None);
        };
        super::carried::model_tile(self, root, &material.key, material.path, material.overlay)
    }

    /// A flat block icon; a declared flipbook shows its first frame.
    pub(super) fn flat_sprite(
        &self,
        root: &Path,
        path: &str,
    ) -> Result<Option<IconSprite>, AssetError> {
        Ok(self
            .texture_frame(root, path, None)?
            .and_then(|decoded| super::sprites::bounded_sprite(decoded).map(|(sprite, _)| sprite)))
    }

    /// Model artwork retains source resolution after selecting its declared animation frame.
    pub(super) fn model_frame_sprite(
        &self,
        root: &Path,
        destination: &str,
        path: &str,
    ) -> Result<Option<IconSprite>, AssetError> {
        let Some(decoded) = self.texture_frame(root, path, Some(destination))? else {
            return Ok(None);
        };
        Ok(Some(IconSprite {
            width: decoded.width as u16,
            height: decoded.height as u16,
            rgba8: decoded.rgba8.into(),
        }))
    }

    /// Loads a declared texture frame before applying consumer-specific dimensions.
    fn texture_frame(
        &self,
        root: &Path,
        path: &str,
        destination: Option<&str>,
    ) -> Result<Option<pack_compile_input::image::DecodedTexture>, AssetError> {
        let file = static_texture_path(root, path, path)?;
        if !file.is_file() {
            return Ok(None);
        }
        let stem = |texture: &str| {
            texture
                .strip_suffix(".png")
                .or_else(|| texture.strip_suffix(".tga"))
                .unwrap_or(texture)
                .to_owned()
        };
        let flipbook = if let Some(pack) = self.pack.as_ref() {
            let selected = if let Some(destination) = destination {
                pack_compile_input::pack::select_flipbook_index(
                    pack.flipbooks
                        .iter()
                        .enumerate()
                        .filter(|(_, source)| {
                            source.atlas_tile.as_ref() == destination
                                && stem(&source.texture_path) == stem(path)
                        })
                        .map(|(index, source)| {
                            (index, source.atlas_index, source.atlas_tile_variant)
                        }),
                    None,
                    path,
                )?
            } else {
                None
            };
            selected
                .map(|index| (index, &pack.flipbooks[index], true))
                .or_else(|| {
                    pack.flipbooks
                        .iter()
                        .enumerate()
                        .filter(|(_, source)| stem(&source.texture_path) == stem(path))
                        .min_by_key(|(_, source)| source.replicate)
                        .map(|(index, source)| (index, source, false))
                })
        } else {
            None
        };
        let decoded = if let Some((index, flipbook, uses_timeline)) = flipbook {
            let first_frame = if uses_timeline {
                flipbook.frames.first().copied().unwrap_or(0)
            } else {
                0
            };
            let mut decoded = pack_compile_input::image::decode_model_texture(
                &file,
                path,
                Some((index, first_frame)),
            )?;
            if decoded.width == decoded.height {
                let (rgba8, side) = pack_compile_input::image::replicated_tile(
                    decoded.rgba8.into_vec(),
                    decoded.width,
                    if destination.is_some() {
                        flipbook.replicate
                    } else {
                        1
                    },
                );
                decoded.rgba8 = rgba8;
                decoded.width = side;
                decoded.height = side;
            }
            decoded
        } else if destination.is_some() {
            pack_compile_input::image::decode_model_texture(&file, path, None)?
        } else {
            decode_texture(&file, path)?
        };
        Ok(Some(decoded))
    }

    /// Loads a bounded sprite or an unresized square frame for carried-face baking.
    pub(super) fn sprite_with_strip_frame(
        root: &Path,
        path: &str,
        first_strip_frame: bool,
    ) -> Result<Option<IconSprite>, AssetError> {
        let file = static_texture_path(root, path, path)?;
        if !file.is_file() {
            return Ok(None);
        }
        let mut decoded = decode_texture(&file, path)?;
        if first_strip_frame {
            pack_compile_input::image::retain_first_strip_frame(&mut decoded);
            if decoded.width == decoded.height
                && decoded.width >= assets::TILE_SIZE
                && decoded.width.is_power_of_two()
            {
                return Ok(Some(IconSprite {
                    width: decoded.width as u16,
                    height: decoded.height as u16,
                    rgba8: Arc::from(decoded.rgba8),
                }));
            }
            return Ok(None);
        }
        Ok(super::sprites::bounded_sprite(decoded).map(|(sprite, _)| sprite))
    }

    /// A model texture to sample, as large as the block-entity carrier packs; `None` when absent
    /// or larger.
    pub(super) fn model_texture(root: &Path, path: &str) -> Result<Option<IconSprite>, AssetError> {
        let file = static_texture_path(root, path, path)?;
        if !file.is_file() {
            return Ok(None);
        }
        // Bound the size before decoding, whose allocation limit only fits carrier-sized art.
        let oversized =
            |(width, height): (u32, u32)| width.max(height) > crate::block_entity::MAX_TEXTURE_SIDE;
        if image::image_dimensions(&file).is_ok_and(oversized) {
            return Ok(None);
        }
        let decoded = decode_texture(&file, path)?;
        if oversized((decoded.width, decoded.height)) {
            return Ok(None);
        }
        Ok(Some(IconSprite {
            width: decoded.width as u16,
            height: decoded.height as u16,
            rgba8: decoded.rgba8.into(),
        }))
    }
}

#[cfg(test)]
#[path = "blocks/respawn_anchor_tests.rs"]
mod respawn_anchor_tests;

#[cfg(test)]
#[path = "blocks/piston_tests.rs"]
mod piston_tests;

#[cfg(test)]
#[path = "blocks/tests.rs"]
mod tests;

#[cfg(test)]
#[path = "blocks/crafter_tests.rs"]
mod crafter_tests;

#[cfg(test)]
#[path = "blocks/observer_tests.rs"]
mod observer_tests;

#[cfg(test)]
#[path = "blocks/lightning_rod_tests.rs"]
mod lightning_rod_tests;

#[cfg(test)]
#[path = "blocks/button_tests.rs"]
mod button_tests;

#[cfg(test)]
#[path = "blocks/lectern_tests.rs"]
mod lectern_tests;

#[cfg(test)]
#[path = "blocks/pumpkin_tests.rs"]
mod pumpkin_tests;

#[cfg(test)]
#[path = "blocks/bookshelf_tests.rs"]
mod bookshelf_tests;

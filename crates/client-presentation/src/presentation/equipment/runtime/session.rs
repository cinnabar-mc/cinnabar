//! The session's server items: component facts and pack icons, so custom items draw in the
//! hand and on the body as the vanilla client draws component items.

use super::*;

use crate::session_assets::SessionItems;

/// Session icons get their own mesh id range above the startup item meshes: one per registry
/// item, so no server item goes without its mesh.
pub(super) const MAX_SESSION_MESHES: usize = protocol::MAX_ITEM_REGISTRY_ENTRIES;

/// A session's icon sprites packed for the artwork pages, before placement on them.
#[derive(Clone)]
pub struct StagedSessionIcons {
    sprites: Vec<IconSprite>,
    by_identifier: BTreeMap<Box<str>, BTreeMap<u32, usize>>,
    block_sheets: BTreeMap<Box<str>, usize>,
    block_alpha: BTreeMap<Box<str>, render_model::HandItemAlphaMode>,
    models: BTreeMap<usize, Arc<[render_model::ActorRigVertex]>>,
    atlas: SpriteAtlas,
}

impl StagedSessionIcons {
    /// Packs the pack's item icons and custom block material sheets; `None` when the session has
    /// none.
    pub fn stage(items: Option<&SessionItems>) -> Option<Self> {
        Self::stage_icons(items?.icons.as_deref()?)
    }

    /// Packs `icons` without the item components, so a pack worker can stage them.
    pub fn stage_icons(icons: &client_ui::ui_runtime::presentation::SessionIcons) -> Option<Self> {
        let mut sprites = Vec::new();
        let mut by_identifier: BTreeMap<Box<str>, BTreeMap<u32, usize>> = BTreeMap::new();
        let mut block_sheets = BTreeMap::new();
        let mut animations = BTreeMap::new();
        let mut block_alpha = BTreeMap::new();
        let mut models = BTreeMap::new();
        for icon in icons.icons.iter().take(MAX_SESSION_MESHES) {
            let (Ok(width), Ok(height)) = (u16::try_from(icon.width), u16::try_from(icon.height))
            else {
                continue;
            };
            if by_identifier
                .get(icon.identifier.as_ref())
                .is_some_and(|variants| variants.contains_key(&icon.metadata))
            {
                continue;
            }
            by_identifier
                .entry(Box::from(icon.identifier.as_ref()))
                .or_default()
                .insert(icon.metadata, sprites.len());
            let mut rgba8: Arc<[u8]> = Arc::from(&icon.rgba8[..]);
            if icons.cut_out.contains(&icon.identifier) {
                cut_out_held_texels(Arc::make_mut(&mut rgba8));
            }
            sprites.push(IconSprite {
                width,
                height,
                rgba8,
            });
        }
        let [width, height] = assets::BLOCK_ITEM_SHEET_SIZE;
        for sheet in &icons.block_sheets {
            if sprites.len() >= MAX_SESSION_MESHES
                || [sheet.width, sheet.height] != [u32::from(width), u32::from(height)]
                || block_sheets.contains_key(sheet.identifier.as_ref())
            {
                continue;
            }
            if let Some(animation) = icons.block_animations.get(&sheet.identifier) {
                animations.insert(sprites.len(), Arc::clone(animation));
            }
            if let Some(model) = icons.block_models.get(&sheet.identifier) {
                models.insert(sprites.len(), Arc::clone(model));
            }
            block_sheets.insert(Box::from(sheet.identifier.as_ref()), sprites.len());
            let flags = icons
                .block_material_flags
                .get(sheet.identifier.as_ref())
                .copied()
                .unwrap_or_default();
            block_alpha.insert(
                Box::from(sheet.identifier.as_ref()),
                render_model::equipment::blocks::mode_for_material_flags(flags),
            );
            sprites.push(IconSprite {
                width,
                height,
                rgba8: Arc::from(&sheet.rgba8[..]),
            });
        }
        (!sprites.is_empty()).then(|| Self {
            atlas: SpriteAtlas::pack_blocks(&sprites, animations),
            sprites,
            by_identifier,
            block_sheets,
            block_alpha,
            models,
        })
    }

    /// Publishes the carrier pixels and their schedules under the same admitted locations.
    pub(crate) fn place(
        &self,
        pages: ActorArtworkPages,
    ) -> (ActorArtworkPages, Vec<Option<ActorArtworkLocation>>) {
        let (mut pages, locations) = pages.with_equipment_rasters(self.rasters());
        pages.register_sheet_animations(&locations, &self.atlas.animations);
        (pages, locations)
    }

    pub fn rasters(&self) -> &[EquipmentRaster] {
        &self.atlas.layers
    }
}

/// Trim facts of custom armor tagged `minecraft:trimmable_armors`.
#[derive(Clone)]
pub(super) struct CustomTrim {
    pub(super) slot: ArmorSlot,
    /// The icon trim artwork the item declares.
    pub(super) art: Arc<protocol::CustomArmorTrim>,
    /// Whether the item declares `minecraft:icon`; the reference client generates trimmed
    /// icons only for such items, so a sprite found by another route stays plain.
    pub(super) icon: bool,
}

/// Installed session items: facts by identifier and placed icon sprites.
#[derive(Default)]
pub(super) struct SessionLayer {
    wearable: BTreeMap<Box<str>, ArmorSlot>,
    trimmable: BTreeMap<Box<str>, CustomTrim>,
    sprites: Vec<IconSprite>,
    by_identifier: BTreeMap<Box<str>, BTreeMap<u32, usize>>,
    /// Custom block item to its material sheet's index in `sprites`.
    block_sheets: BTreeMap<Box<str>, usize>,
    block_alpha: BTreeMap<Box<str>, render_model::HandItemAlphaMode>,
    models: BTreeMap<usize, Arc<[render_model::ActorRigVertex]>>,
    placements: Vec<Option<Placement>>,
    locations: Vec<Option<ActorArtworkLocation>>,
}

impl EquipmentRuntime {
    /// Installs the session's item facts and icons (`locations` parallel `icons.rasters()`), or
    /// clears them.
    pub fn set_session_items(
        &mut self,
        items: Option<&SessionItems>,
        icons: Option<StagedSessionIcons>,
        locations: Vec<Option<ActorArtworkLocation>>,
    ) {
        self.meshes
            .retain(|key, _| !matches!(key, MeshKey::Session(_) | MeshKey::SessionBlock(_)));
        let mut layer = SessionLayer::default();
        let mut item_use = (*self.item_facts.base_item_use).clone();
        let mut item_attack = (*self.item_facts.base_item_attack).clone();
        for (identifier, components) in items.into_iter().flat_map(|items| items.components.iter())
        {
            if let Some(slot) = components
                .wearable_slot
                .as_deref()
                .and_then(ArmorSlot::from_wearable_slot)
            {
                layer.wearable.insert(Box::from(identifier.as_ref()), slot);
                if let Some(art) = &components.armor_trim {
                    let trim = CustomTrim {
                        slot,
                        art: Arc::clone(art),
                        icon: components.icon.is_some(),
                    };
                    layer.trimmable.insert(Box::from(identifier.as_ref()), trim);
                }
            }
            if let Some(ticks) = components.use_duration_ticks.filter(|ticks| *ticks > 0) {
                item_use.insert(Box::from(identifier.as_ref()), ticks);
            }
            if let Some(timing) = &components.attack {
                item_attack.insert(Box::from(identifier.as_ref()), timing.clone());
            }
        }
        if let Some(icons) = icons {
            layer.sprites = icons.sprites;
            layer.by_identifier = icons.by_identifier;
            layer.block_sheets = icons.block_sheets;
            layer.block_alpha = icons.block_alpha;
            layer.models = icons.models;
            layer.placements = icons.atlas.placements;
            layer.locations = locations;
        }
        self.item_facts.item_use = Arc::new(item_use);
        self.item_facts.item_attack = Arc::new(item_attack);
        self.session = layer;
        // Wearable declarations can change which attachables draw in the hand.
        if let Some(pack) = &mut self.pack {
            pack.held_reaches.clear();
        }
        self.worn.frame_reaches.clear();
    }

    /// Returns authored session geometry only while its matching sheet is installed.
    pub(super) fn session_block_model(
        &self,
        index: usize,
    ) -> Option<&[render_model::ActorRigVertex]> {
        self.session.models.get(&index).map(AsRef::as_ref)
    }

    /// The armor slot a custom item's `minecraft:wearable` names.
    pub(super) fn wearable_slot(&self, identifier: &str) -> Option<ArmorSlot> {
        self.session.wearable.get(identifier).copied()
    }

    /// The trim facts of custom armor tagged `minecraft:trimmable_armors`.
    pub(super) fn custom_trim(&self, identifier: &str) -> Option<CustomTrim> {
        self.session.trimmable.get(identifier).cloned()
    }

    /// Gives declared session wearables their armor route while preserving specialized models.
    pub(super) fn effective_category(
        &self,
        identifier: &str,
        category: EquipmentCategory,
    ) -> EquipmentCategory {
        category.with_wearable_slot(self.wearable_slot(identifier))
    }

    /// Returns the session block sheet only while its artwork placement is admitted.
    pub(super) fn session_held_block(
        &self,
        identifier: &str,
        metadata: u32,
        block_runtime_id: i32,
    ) -> Option<(usize, Placement, ActorArtworkLocation)> {
        let (identifier, _) = session_lookup_identity(identifier, metadata, block_runtime_id);
        let sheet = *self.session.block_sheets.get(identifier)?;
        let (placement, location) = self.session_placement(sheet)?;
        Some((sheet, placement, location))
    }

    /// Whether the session carries every variant of `identifier` from zero up to `count`.
    pub(super) fn session_has_variants(&self, identifier: &str, count: u32) -> bool {
        self.session
            .by_identifier
            .get(identifier)
            .is_some_and(|variants| (0..count).all(|variant| variants.contains_key(&variant)))
    }

    /// The session icon for `identifier` with its atlas placement and artwork location.
    pub(super) fn session_sprite(
        &self,
        identifier: &str,
        metadata: u32,
        block_runtime_id: i32,
    ) -> Option<(usize, Placement, ActorArtworkLocation)> {
        let (identifier, metadata) =
            session_lookup_identity(identifier, metadata, block_runtime_id);
        let variants = self.session.by_identifier.get(identifier)?;
        let index = *variants.get(&metadata).or_else(|| variants.get(&0))?;
        let (placement, location) = self.session_placement(index)?;
        Some((index, placement, location))
    }

    fn session_placement(&self, index: usize) -> Option<(Placement, ActorArtworkLocation)> {
        let placement = self.session.placements.get(index).copied().flatten()?;
        let location = self
            .session
            .locations
            .get(placement.layer)
            .copied()
            .flatten()?;
        Some((placement, location))
    }

    pub(super) fn session_sprite_pixels(&self, index: usize) -> Option<&IconSprite> {
        self.session.sprites.get(index)
    }

    /// Returns a session cube's alpha mode only when its artwork is admitted.
    pub(super) fn session_block_alpha(
        &self,
        identifier: &str,
        metadata: u32,
        block_runtime_id: i32,
    ) -> Option<render_model::HandItemAlphaMode> {
        let (identifier, _) = session_lookup_identity(identifier, metadata, block_runtime_id);
        let sheet = *self.session.block_sheets.get(identifier)?;
        self.session_placement(sheet)?;
        self.session.block_alpha.get(identifier).copied()
    }
}

/// Maps a legacy color aux identity to its flattened color sibling for session artwork lookups.
pub(super) fn session_visual_identity(identifier: &str, metadata: u32) -> (&str, u32) {
    assets::facts::legacy_color_variant(identifier, metadata)
        .map_or((identifier, metadata), |variant| (variant, 0))
}

/// Legacy aux maps only when no palette block runtime ID takes precedence.
pub(super) fn session_lookup_identity(
    identifier: &str,
    metadata: u32,
    block_runtime_id: i32,
) -> (&str, u32) {
    if block_runtime_id == 0 {
        session_visual_identity(identifier, metadata)
    } else {
        (identifier, metadata)
    }
}

/// Worn item identity after applying a legacy aux redirect, if no palette block takes precedence.
pub(super) fn worn_visual_identity(item: &WornItem) -> (&str, u32) {
    session_lookup_identity(
        &item.identifier,
        item.metadata,
        item.variant.block_runtime_id,
    )
}

/// Mesh rig id of session icon `index`, above the startup item meshes.
pub(super) fn session_mesh_id(index: usize) -> Option<EntityRigId> {
    if index >= MAX_SESSION_MESHES {
        return None;
    }
    Some(item_mesh_rig_id(
        u32::try_from(STARTUP_MESH_ID_CAPACITY + index).ok()?,
    ))
}

/// Makes each texel a held sprite draws opaque and the fainter ones holes.
fn cut_out_held_texels(rgba8: &mut [u8]) {
    for texel in rgba8.as_chunks_mut::<4>().0 {
        texel[3] = render_model::cut_out_alpha(texel[3], render_model::HELD_SPRITE_MINIMUM_ALPHA);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // Session meshes stay in their own id range and refuse indices past it.
    #[test]
    fn session_mesh_ids_sit_above_the_startup_meshes() {
        assert_eq!(
            session_mesh_id(0),
            Some(item_mesh_rig_id(STARTUP_MESH_ID_CAPACITY as u32))
        );
        assert_eq!(session_mesh_id(MAX_SESSION_MESHES), None);
    }
}

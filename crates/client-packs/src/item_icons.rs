//! Session icons for server-defined items: the stack's item_texture.json, and custom block
//! items drawn as their block.

use std::{
    collections::{BTreeMap, HashSet},
    sync::Arc,
};

mod catalog;
mod dials;
mod images;
mod spawn_eggs;
mod tints;
use images::{icon, resolve_key};
pub(super) use tints::carried_grass_tint;
pub(super) mod vanilla;
pub(super) mod vanilla_blocks;
pub use vanilla::install_vanilla_item_assets;
pub(super) use vanilla::vanilla_item_paths_installed;

use resource_pack::LayeredPackView;

use assets::texture::policy::MAX_SUBSCRIBER_BYTES;
use client_ui::ui_runtime::presentation::{SessionIcon, SessionIcons, dye_source_identifier};
use render_model::equipment::blocks::{SheetAnimation, overlay_item};

/// One icon per registry item, the most a session can name.
const MAX_SESSION_ICONS: usize = protocol::MAX_ITEM_REGISTRY_ENTRIES;

/// Resolves each `(identifier, icon key)` through the item texture catalog merged across the
/// whole stack, then `textures/items/<key>`; misses are recorded with their reason. Items in
/// `block_icons` (successes and misses) keep their block rendering instead, except its
/// `declared` items whose icon resolves.
pub fn compile_session_icons(
    view: &LayeredPackView,
    icon_keys: &[(Arc<str>, Arc<str>)],
    mut block_icons: BlockIcons,
) -> Option<Arc<SessionIcons>> {
    let paths = catalog::paths(view);
    let registered = icon_keys
        .iter()
        .map(|(identifier, _)| Arc::clone(identifier))
        .collect::<HashSet<_>>();
    let icon_keys = catalog::icon_keys(view, icon_keys);
    let short_name = |identifier: &str| {
        identifier
            .rsplit_once(':')
            .map_or(identifier, |(_, name)| name)
            .to_owned()
    };
    let resolve = |identifier: &str, key: &str, icon_count: usize, retained_bytes: usize| {
        resolve_key(
            view,
            &paths,
            key,
            MAX_SESSION_ICONS.saturating_sub(icon_count),
            MAX_SUBSCRIBER_BYTES.saturating_sub(retained_bytes),
            !identifier.starts_with("minecraft:") || key != short_name(identifier),
        )
    };
    let mut icons = Vec::new();
    let mut retained_bytes = 0;
    // Items whose icon key supplied variant zero; that icon covers every variant.
    let mut keyed = HashSet::new();
    for (identifier, key) in &icon_keys {
        if block_icons.declared.contains(identifier)
            && let Ok(textures) = resolve(identifier, key, icons.len(), retained_bytes)
            && textures.iter().any(|(metadata, _)| *metadata == 0)
        {
            append_sprites(
                &mut icons,
                identifier,
                textures,
                &mut retained_bytes,
                &mut keyed,
            );
        }
    }
    block_icons.remove(&keyed);
    let BlockIcons {
        icons: block_icons,
        block_sheets,
        block_material_flags,
        mut block_animations,
        animation_bytes: _,
        mut block_models,
        misses: block_misses,
        declared: _,
        thumbnails: mut block_thumbnails,
    } = block_icons;
    let block_rendered = block_icons
        .iter()
        .map(|icon| Arc::clone(&icon.identifier))
        .chain(
            block_sheets
                .iter()
                .map(|sheet| Arc::clone(&sheet.identifier)),
        )
        .chain(
            block_misses
                .iter()
                .map(|(identifier, _)| Arc::clone(identifier)),
        )
        .collect::<HashSet<_>>();
    // Explicit icon components outrank short-name guesses when the icon cap bites.
    let (guessed, explicit): (Vec<_>, Vec<_>) = icon_keys
        .iter()
        .filter(|(identifier, _)| {
            !block_rendered.contains(identifier) && !keyed.contains(identifier)
        })
        .partition(|(identifier, key)| {
            key.as_ref() == short_name(identifier)
                && (identifier.starts_with("minecraft:") || !paths.contains_key(key.as_ref()))
        });
    let mut bounded_sheets = Vec::new();
    append_block_icons(
        &mut bounded_sheets,
        block_sheets.into_iter(),
        &mut retained_bytes,
    );
    let block_sheets = bounded_sheets;
    if !block_animations.is_empty() || !block_models.is_empty() {
        let admitted = block_sheets
            .iter()
            .map(|sheet| sheet.identifier.as_ref())
            .collect::<HashSet<_>>();
        block_animations.retain(|identifier, _| admitted.contains(identifier.as_ref()));
        block_models.retain(|identifier, _| admitted.contains(identifier.as_ref()));
    }
    let mut misses = std::collections::HashMap::new();
    for (identifier, reason) in block_misses {
        if misses.len() < MAX_SESSION_ICONS {
            misses.insert(identifier, reason);
        }
    }
    let explicit_count = explicit.len();
    let mut block_icons = block_icons.into_iter();
    for (index, (identifier, key)) in explicit.into_iter().chain(guessed).enumerate() {
        // Block items rank after explicit icons and before short-name guesses.
        if index == explicit_count {
            append_block_icons(&mut icons, block_icons.by_ref(), &mut retained_bytes);
        }
        if icons.len() >= MAX_SESSION_ICONS {
            break;
        }
        match resolve(identifier, key, icons.len(), retained_bytes) {
            Ok(textures) => append_sprites(
                &mut icons,
                identifier,
                textures,
                &mut retained_bytes,
                &mut keyed,
            ),
            Err(reason) => {
                // A short-name guess that misses is the normal vanilla-item case.
                if key.as_ref() != short_name(identifier) && misses.len() < MAX_SESSION_ICONS {
                    misses.insert(Arc::clone(identifier), reason.into_boxed_str());
                }
            }
        }
    }
    append_block_icons(&mut icons, block_icons, &mut retained_bytes);
    dials::append(view, &mut icons, &mut retained_bytes);
    spawn_eggs::append(
        view,
        &registered,
        &paths,
        &block_rendered,
        &keyed,
        &mut icons,
        &mut retained_bytes,
    );
    vanilla::append(view, &mut icons, &mut retained_bytes);
    tint_leather_icons(&mut icons, &mut retained_bytes);
    // Equipment staging admits block sheets after every icon under the same cap.
    let pin_limit = MAX_SESSION_ICONS.saturating_sub(block_sheets.len());
    vanilla::pin(&mut icons, &mut retained_bytes, &keyed, pin_limit);
    block_thumbnails.retain(|_, icon| {
        let fits = icon.rgba8.len() <= MAX_SUBSCRIBER_BYTES.saturating_sub(retained_bytes);
        retained_bytes += if fits { icon.rgba8.len() } else { 0 };
        fits
    });
    (!icons.is_empty()
        || !block_sheets.is_empty()
        || !block_thumbnails.is_empty()
        || !misses.is_empty())
    .then(|| {
        Arc::new(SessionIcons {
            icons,
            block_thumbnails,
            // Pack icons draw each texel solid or not at all; leather alpha masks its dye instead.
            cut_out: keyed
                .into_iter()
                .filter(|identifier| !assets::facts::pack::leather_item(identifier))
                .collect(),
            block_material_flags,
            block_animations,
            block_models,
            block_sheets,
            misses,
        })
    })
}

/// Leather artwork ships grey and the client tints it. Each leather icon draws in the default
/// leather colour, so held items, previews and dropped items see the finished colour, and its
/// untinted pixels stay under [`dye_source_identifier`] for a stack's dye to mask.
fn tint_leather_icons(icons: &mut Vec<SessionIcon>, retained_bytes: &mut usize) {
    let default = assets::DEFAULT_LEATHER_RGB;
    let tint = [(default >> 16) as u8, (default >> 8) as u8, default as u8];
    let mut sources = Vec::new();
    for icon in icons
        .iter_mut()
        .filter(|icon| assets::facts::pack::leather_item(&icon.identifier))
    {
        let source = icon.rgba8.clone();
        for texel in icon.rgba8.as_chunks_mut::<4>().0 {
            *texel = assets::color_mask_texel(*texel, tint);
        }
        if source.len() <= MAX_SUBSCRIBER_BYTES.saturating_sub(*retained_bytes) {
            *retained_bytes += source.len();
            sources.push(SessionIcon {
                identifier: dye_source_identifier(&icon.identifier).into(),
                metadata: icon.metadata,
                width: icon.width,
                height: icon.height,
                rgba8: source,
            });
        }
    }
    icons.extend(sources);
}

/// Adds one item's resolved variants, marking it in `keyed` once variant zero is present.
fn append_sprites(
    icons: &mut Vec<SessionIcon>,
    identifier: &Arc<str>,
    textures: Vec<(u32, pack_runtime::pack_textures::DecodedTexture)>,
    retained_bytes: &mut usize,
    keyed: &mut HashSet<Arc<str>>,
) {
    for (metadata, texture) in textures {
        if icons.len() >= MAX_SESSION_ICONS {
            break;
        }
        if metadata == 0 {
            keyed.insert(Arc::clone(identifier));
        }
        let mut sprite = icon(Arc::clone(identifier), texture);
        sprite.metadata = metadata;
        *retained_bytes += sprite.rgba8.len();
        icons.push(sprite);
    }
}

/// Preserves block icon priority without exceeding the shared retained pixel budget.
fn append_block_icons(
    icons: &mut Vec<SessionIcon>,
    blocks: impl Iterator<Item = SessionIcon>,
    retained_bytes: &mut usize,
) {
    for icon in blocks {
        if icons.len() >= MAX_SESSION_ICONS {
            break;
        }
        if icon.rgba8.len() <= MAX_SUBSCRIBER_BYTES.saturating_sub(*retained_bytes) {
            *retained_bytes += icon.rgba8.len();
            icons.push(icon);
        }
    }
}

/// Custom block item thumbnails, held models and material sheets, and why a block item has no thumbnail.
#[derive(Default)]
pub struct BlockIcons {
    pub icons: Vec<SessionIcon>,
    pub block_sheets: Vec<SessionIcon>,
    pub block_models: BTreeMap<Arc<str>, Arc<[render_model::ActorRigVertex]>>,
    pub block_animations: BTreeMap<Arc<str>, Arc<SheetAnimation>>,
    pub(crate) animation_bytes: usize,
    pub block_material_flags: BTreeMap<Arc<str>, u32>,
    pub misses: Vec<(Arc<str>, Box<str>)>,
    /// Items that declare an icon of their own, drawn as the block only when it has no image.
    pub declared: HashSet<Arc<str>>,
    /// See [`SessionIcons::block_thumbnails`].
    pub thumbnails: BTreeMap<u32, SessionIcon>,
}

impl BlockIcons {
    /// Equipment selects the first sheet for each identifier, including variant lists.
    fn push_sheet(
        &mut self,
        sheet: SessionIcon,
        animation: Option<Arc<SheetAnimation>>,
        flags: u32,
    ) {
        let first = self
            .block_material_flags
            .insert(sheet.identifier.clone(), flags)
            .is_none();
        if first && let Some(animation) = animation {
            // Bound retained frame storage independently, as for carried model vertices.
            // The initial sheet remains usable when further tiles do not fit.
            let bytes = animation
                .tracks
                .iter()
                .map(|track| {
                    std::mem::size_of_val(&*track.frames)
                        + track.tiles.values().map(|tile| tile.len()).sum::<usize>()
                })
                .sum::<usize>();
            if bytes <= MAX_SUBSCRIBER_BYTES.saturating_sub(self.animation_bytes) {
                self.animation_bytes += bytes;
                self.block_animations
                    .insert(sheet.identifier.clone(), animation);
            }
        }
        self.block_sheets.push(sheet);
    }

    /// Discards the block rendering of `items`.
    fn remove(&mut self, items: &HashSet<Arc<str>>) {
        self.icons.retain(|icon| !items.contains(&icon.identifier));
        self.block_sheets
            .retain(|sheet| !items.contains(&sheet.identifier));
        self.block_animations
            .retain(|item, _| !items.contains(item));
        self.block_models.retain(|item, _| !items.contains(item));
        self.block_material_flags
            .retain(|item, _| !items.contains(item));
        self.misses.retain(|(item, _)| !items.contains(item));
    }
}

#[cfg(test)]
use pack_runtime::custom_block_items;

/// Thumbnails of each block item's block in its default (first) state, whose overlay index is
/// the block's first palette state, or first `hashed_states` entry in a hashed session. A plain
/// cube state also yields the six-face sheet hands draw as that cube.
#[cfg(any(test, feature = "test-support"))]
pub fn custom_block_icons(
    overlay: &assets::BlockOverlay,
    blocks: &protocol::CustomBlocks,
    hashed: bool,
    block_items: &[(Arc<str>, Arc<str>)],
    base: Option<&assets::RuntimeAssets>,
) -> BlockIcons {
    let inputs = pack_runtime::PackInputs {
        block_items: block_items.to_vec(),
        ..Default::default()
    };
    custom_block_icons_with_tint(overlay, blocks, hashed, &inputs, base, None)
}

/// Draws the block items of `inputs`, resolving supported carried tint colours independently of
/// placed biome shading.
pub(super) fn custom_block_icons_with_tint(
    overlay: &assets::BlockOverlay,
    blocks: &protocol::CustomBlocks,
    hashed: bool,
    inputs: &pack_runtime::PackInputs,
    base: Option<&assets::RuntimeAssets>,
    grass: Option<[u8; 3]>,
) -> BlockIcons {
    let mut first_state = std::collections::HashMap::new();
    let mut offset = 0usize;
    for block in blocks.blocks.iter() {
        if block.visual.materialization_disabled {
            break;
        }
        let count = if hashed {
            block.hashed_states().len()
        } else {
            block.state_count as usize
        };
        if count > 0 {
            first_state.insert(Arc::clone(&block.name), offset);
        }
        offset = offset.saturating_add(count);
    }
    let session_icon = |identifier: &Arc<str>, sprite: assets::IconSprite| SessionIcon {
        identifier: Arc::clone(identifier),
        metadata: 0,
        width: u32::from(sprite.width),
        height: u32::from(sprite.height),
        rgba8: sprite.rgba8.to_vec().into_boxed_slice(),
    };
    let mut result = BlockIcons {
        declared: inputs.declared_icon_blocks.iter().cloned().collect(),
        ..Default::default()
    };
    let mut model_bytes = 0usize;
    let block_items = inputs.block_items.iter().map(|(item, block)| (item, block));
    let declared = inputs
        .declared_icon_blocks
        .iter()
        .map(|block| (block, block));
    for (identifier, block) in block_items.chain(declared).take(MAX_SESSION_ICONS) {
        let visual = first_state.get(block).copied();
        if let Some(visual) = visual
            && let Some((sheet, model)) = overlay_item(overlay, visual, base, &|flags| {
                (flags & assets::MATERIAL_FLAG_TINT_MASK == assets::MATERIAL_FLAG_GRASS_TINT)
                    .then_some(grass)
                    .flatten()
            })
            .filter(|(_, model)| {
                let bytes = model.as_ref().map_or(0, |model| {
                    model
                        .len()
                        .saturating_mul(std::mem::size_of::<render_model::ActorRigVertex>())
                });
                if bytes > MAX_SUBSCRIBER_BYTES.saturating_sub(model_bytes) {
                    return false;
                }
                model_bytes += bytes;
                true
            })
        {
            let block = overlay.visuals[visual];
            let mut material_flags = block.faces.iter().fold(0, |flags, material| {
                flags | overlay.materials[*material as usize].flags
            });
            if model.is_some() {
                for part in
                    assets::model_template_parts(&overlay.model_templates, block.model_template)
                        .into_iter()
                        .flatten()
                {
                    for quad in
                        &overlay.model_quads[part.quad_start as usize..][..part.quad_count as usize]
                    {
                        material_flags |= overlay.materials[quad.material as usize].flags;
                    }
                }
            }
            if let Some(model) = model {
                result
                    .block_models
                    .insert(Arc::clone(identifier), model.into());
            }
            result.push_sheet(
                session_icon(identifier, sheet.sprite),
                sheet.animation,
                material_flags,
            );
        }
        match visual.and_then(|visual| {
            pack_entity_compiler::overlay_block_icon_with_tint(overlay, visual, base, &|flags| {
                (flags & assets::MATERIAL_FLAG_TINT_MASK == assets::MATERIAL_FLAG_GRASS_TINT)
                    .then_some(grass)
                    .flatten()
            })
        }) {
            Some(sprite) => result.icons.push(session_icon(identifier, sprite)),
            None => result.misses.push((
                Arc::clone(identifier),
                format!("custom block {block} has no drawable default-state visual").into(),
            )),
        }
    }
    result
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod hd_page_tests;

#[cfg(test)]
mod capture_tests;

#[cfg(test)]
mod startup_snapshot_tests;

#[cfg(test)]
mod startup_fixture;

#[cfg(test)]
mod startup_held_tests;

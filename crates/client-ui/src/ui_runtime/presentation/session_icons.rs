//! Icons for server-defined items, packed onto the last dynamic UI page.

use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    sync::{Arc, Mutex, OnceLock},
};

use assets::texture::policy::{TexturePolicy, device_policy};
use render_model::UiTexturePage;
use ui::UiMesh;

use {
    super::{
        UiPresentationRuntime, dynamic_textures,
        gui_models::{IconKey, icon_key, ordinary_cube_sheet, sheet_faces},
        item_gui,
    },
    ui::IconRef,
};

const MIN_PAGE_SIDE: u32 = render_model::UI_DYNAMIC_PAGE_SIDE;
type IconRefs = HashMap<Arc<str>, BTreeMap<u32, IconRef>>;
const GUTTER: u32 = 1;
const MAX_LOGGED_MISSES: usize = 512;

mod fit;
mod held;

/// Resolves session overrides before vanilla artwork, retaining the variant-zero fallback. A
/// vanilla block thumbnail the session's packs redrew replaces its startup sprite.
pub(super) fn lookup_icon(
    session: &SessionIconPage,
    catalog: Option<&assets::RuntimeIconCatalog>,
    refs: Option<&[IconRef]>,
    identifier: &str,
    metadata: u32,
) -> Option<IconRef> {
    session.icon(identifier, metadata).or_else(|| {
        let sprite = catalog?.lookup_index(identifier, metadata)?;
        session
            .thumbnails
            .get(&(sprite as u32))
            .or_else(|| refs?.get(sprite))
            .copied()
    })
}

/// The identifier under which a session keeps the untinted source of a leather item's icon: the
/// icon itself draws in the default leather colour, and a stack's dye masks this source instead.
pub fn dye_source_identifier(identifier: &str) -> String {
    format!("{identifier}#dye_source")
}

/// One server item icon in straight-alpha RGBA8.
#[derive(Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct SessionIcon {
    pub identifier: Arc<str>,
    pub metadata: u32,
    pub width: u32,
    pub height: u32,
    pub rgba8: Box<[u8]>,
}

/// The session's server item icons; later entries for an identifier are ignored.
#[derive(Debug, Default, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct SessionIcons {
    pub icons: Vec<SessionIcon>,
    /// Items whose texels draw solid or not at all: any alpha is solid in the inventory, while
    /// world sprites leave alpha below [`render_model::HELD_SPRITE_MINIMUM_ALPHA`] empty.
    pub cut_out: BTreeSet<Arc<str>>,
    /// Material sheets (`assets::BLOCK_ITEM_SHEET_SIZE`) for custom block items.
    pub block_sheets: Vec<SessionIcon>,
    /// Material timelines for the first carried sheet of each item.
    pub block_animations: BTreeMap<Arc<str>, Arc<render_model::equipment::blocks::SheetAnimation>>,
    /// Exact held models with UVs relative to the item's matching material sheet.
    pub block_models: BTreeMap<Arc<str>, Arc<[render_model::ActorRigVertex]>>,
    /// Admitted face material flags for each custom block item's sheet.
    pub block_material_flags: BTreeMap<Arc<str>, u32>,
    /// Vanilla shaped-block thumbnails redrawn with pack textures, by the startup icon sprite each
    /// replaces. Only slots draw them: held and dropped blocks keep their model.
    pub block_thumbnails: BTreeMap<u32, SessionIcon>,
    /// Why an item's icon key did not resolve to an image, for diagnostics.
    pub misses: HashMap<Arc<str>, Box<str>>,
}

/// The packed page and lookups for the icons last seen on the UI runtime.
#[derive(Default)]
pub(super) struct SessionIconPage {
    source: Option<Arc<SessionIcons>>,
    refs: IconRefs,
    /// Redrawn vanilla block thumbnails by startup icon sprite.
    thumbnails: HashMap<u32, IconRef>,
    pub(super) sheets: IconRefs,
    /// The world cell of each inventory cell whose art differs in the world.
    world_cells: BTreeMap<IconKey, IconKey>,
    /// Only admitted sprites get meshes; replacing the page replaces this lazy cache.
    held_sprites: BTreeMap<IconKey, HeldSprite>,
    held_meshes: Mutex<held::HeldMeshes>,
    /// GUI cubes of custom block items, keyed by their flat thumbnail as vanilla GUI models are.
    pub(super) models: BTreeMap<IconKey, Arc<UiMesh>>,
    pub(super) page: Option<UiTexturePage>,
    generation: u64,
    /// A newer set packing on a worker; the installed set draws until it lands.
    packing: Option<Packing>,
}

impl SessionIconPage {
    /// The original pixels of the admitted exact variant or its variant-zero fallback.
    pub(super) fn sprite(&self, identifier: &str, metadata: u32) -> Option<&SessionIcon> {
        let source = self.icon(identifier, metadata)?;
        let held = self.held_sprites.get(&icon_key(source))?;
        self.source.as_ref()?.icons.get(held.index)
    }

    /// Converts admitted pixels once per installed page for the compatibility CPU preview.
    pub(super) fn sprite_pixels(&self, identifier: &str, metadata: u32) -> Option<Arc<[u8]>> {
        let source = self.icon(identifier, metadata)?;
        let held = self.held_sprites.get(&icon_key(source))?;
        let sprite = self.source.as_ref()?.icons.get(held.index)?;
        Some(Arc::clone(
            held.pixels.get_or_init(|| Arc::from(&*sprite.rgba8)),
        ))
    }

    /// The region world sprites sample for `icon`, which is `icon` itself for most art.
    pub(super) fn world_icon(&self, icon: IconRef) -> IconRef {
        let cell = icon_key(icon);
        let (page, uv) = self.world_cells.get(&cell).copied().unwrap_or(cell);
        IconRef { page, uv, ..icon }
    }

    /// Pairs the sprite's world region with its lazily extruded alpha edges.
    pub(super) fn held_sprite(
        &self,
        identifier: &str,
        metadata: u32,
    ) -> Option<(IconRef, Arc<[render_model::ActorRigVertex]>)> {
        let source = self.icon(identifier, metadata)?;
        let held = self.held_sprites.get(&icon_key(source))?;
        if held.rejected.get().is_some() {
            return None;
        }
        let mut cache = self.held_meshes.lock().ok()?;
        if let Some(vertices) = cache.get(icon_key(source)) {
            return Some((self.world_icon(source), vertices));
        }
        let sprite = self.source.as_ref()?.icons.get(held.index)?;
        let drawn = |texel: &[u8; 4]| texel[3] >= render_model::HELD_SPRITE_MINIMUM_ALPHA;
        let vertices = sprite
            .rgba8
            .as_chunks()
            .0
            .iter()
            .any(drawn)
            .then(|| {
                render_model::held_sprite_vertices(
                    sprite.width as usize,
                    sprite.height as usize,
                    &sprite.rgba8,
                    [0.0, 0.0, 1.0, 1.0],
                )
            })
            .flatten()
            .filter(|vertices| UiMesh::check_size(vertices.len(), vertices.len(), 1).is_ok());
        let Some(vertices) = vertices else {
            let _ = held.rejected.set(());
            return None;
        };
        let vertices: Arc<[render_model::ActorRigVertex]> = vertices.into();
        cache.insert(icon_key(source), Arc::clone(&vertices))?;
        Some((self.world_icon(source), vertices))
    }

    /// Shares exact block geometry, its admitted sheet and material alpha mode for previews.
    pub(super) fn held_block(
        &self,
        identifier: &str,
        metadata: u32,
    ) -> Option<(
        IconRef,
        Arc<[render_model::ActorRigVertex]>,
        render_model::HandItemAlphaMode,
    )> {
        let source = self.sheets.get(identifier)?;
        let source = *source.get(&metadata).or_else(|| source.get(&0))?;
        let icons = self.source.as_ref()?;
        let vertices = icons.block_models.get(identifier)?.clone();
        let flags = icons
            .block_material_flags
            .get(identifier)
            .copied()
            .unwrap_or_default();
        Some((
            source,
            vertices,
            render_model::equipment::blocks::mode_for_material_flags(flags),
        ))
    }

    /// How many consecutive variants from zero the session carries for `identifier`.
    pub(super) fn frame_count(&self, identifier: &str) -> u32 {
        self.refs.get(identifier).map_or(0, |variants| {
            (0..)
                .take_while(|frame| variants.contains_key(frame))
                .count() as u32
        })
    }

    /// Returns a session override for the requested variant, then variant zero.
    fn icon(&self, identifier: &str, metadata: u32) -> Option<IconRef> {
        self.refs
            .get(identifier)
            .and_then(|variants| variants.get(&metadata).or_else(|| variants.get(&0)))
            .copied()
    }
}

/// A source index and mesh owned by the installed session page's generation.
struct HeldSprite {
    index: usize,
    pixels: OnceLock<Arc<[u8]>>,
    rejected: OnceLock<()>,
}

/// An icon set packing off the frame, and where its page lands.
struct Packing {
    source: Arc<SessionIcons>,
    done: crossbeam_channel::Receiver<Option<PackedIcons>>,
    ready: std::task::Poll<Option<PackedIcons>>,
}

/// Inline packing bounds both copied texels and the allocated page to one minimal page.
const MAX_INLINE_PACK_TEXELS: u64 = MIN_PAGE_SIDE as u64 * MIN_PAGE_SIDE as u64;

impl UiPresentationRuntime {
    /// Changes whenever session icons are replaced; pixels copied from them are stale after.
    pub fn session_icon_generation(&self) -> u64 {
        self.images.session_icons.generation
    }

    /// Admitted crossbow drawing roles share the pulling atlas across cells and dropped sprites.
    pub fn item_icon_key(
        identifier: &str,
        metadata: u32,
        animation: assets::item_use::ItemUseAnimation,
        charged_projectile: assets::item_use::ItemProjectileRole,
        animation_frame: Option<u32>,
    ) -> (&str, u32) {
        if animation != assets::item_use::ItemUseAnimation::Crossbow {
            return (identifier, metadata);
        }
        let frame = animation_frame.unwrap_or_else(|| {
            inventory::crossbow_animation_frame(None, 0, Some(charged_projectile), false)
        });
        if frame == 0 {
            (identifier, metadata)
        } else {
            ("minecraft:crossbow_pulling", frame - 1)
        }
    }

    /// Resolves an item identity to its icon: a server icon for this session
    /// first, then the vanilla atlas. Unknown items keep only the slot frame.
    pub fn item_icon(&self, identifier: &str, metadata: u32) -> Option<IconRef> {
        let icon = lookup_icon(
            &self.images.session_icons,
            self.images.icon_catalog.as_deref(),
            self.images.icon_refs.as_deref(),
            identifier,
            metadata,
        );
        if icon.is_none() {
            self.note_missing_icon(identifier, metadata);
        }
        icon
    }

    /// Returns startup artwork even when the session supplies an override for this variant.
    pub fn startup_item_icon(&self, identifier: &str, metadata: u32) -> Option<IconRef> {
        let sprite = self
            .images
            .icon_catalog
            .as_deref()?
            .lookup_index(identifier, metadata)?;
        self.images.icon_refs.as_deref()?.get(sprite).copied()
    }

    /// Returns the session override for this item variant, falling back to variant zero.
    pub fn session_item_icon(&self, identifier: &str, metadata: u32) -> Option<IconRef> {
        self.images.session_icons.icon(identifier, metadata)
    }

    /// Logs the hotbar's identifiers and icon presence whenever they change.
    pub fn note_hotbar(&mut self, slots: [Option<(Arc<str>, bool)>; 9]) {
        if slots == self.images.logged_hotbar {
            return;
        }
        let shown = slots
            .iter()
            .map(|slot| match slot {
                Some((identifier, true)) => identifier.to_string(),
                Some((identifier, false)) => format!("{identifier} (no icon)"),
                None => "-".to_owned(),
            })
            .collect::<Vec<_>>();
        tracing::info!(slots = ?shown, "hotbar changed");
        self.images.logged_hotbar = slots;
    }

    /// Logs once per identifier why no icon resolved: the session, pack and vanilla lookups.
    fn note_missing_icon(&self, identifier: &str, metadata: u32) {
        let Ok(mut seen) = self.images.missing_icons.lock() else {
            return;
        };
        if seen.len() >= MAX_LOGGED_MISSES || !seen.insert(identifier.to_owned()) {
            return;
        }
        let session = self.images.session_icons.source.as_ref().map_or_else(
            || "no session icons (no server pack icons)".to_owned(),
            |icons| {
                icons.misses.get(identifier).map_or_else(
                    || "not among the pack stack's item icon keys".to_owned(),
                    |reason| reason.to_string(),
                )
            },
        );
        let vanilla = if self.images.icon_catalog.is_none() {
            "vanilla icon carrier not loaded"
        } else {
            "not in the vanilla icon catalog"
        };
        // Debug level: opening the creative search can miss hundreds at once, and every line
        // costs a synchronous console write in browsers.
        tracing::debug!(
            identifier,
            metadata,
            custom = !identifier.starts_with("minecraft:"),
            "no icon for item: session/pack: {session}; vanilla: {vanilla}"
        );
    }
}

/// Repacks the page when the runtime's icon set changes identity. A large set packs on a
/// worker while the installed set keeps drawing, and installs on the frame it lands.
pub(super) fn observe(runtime: &mut UiPresentationRuntime, icons: Option<&Arc<SessionIcons>>) {
    let unchanged = match (&runtime.images.session_icons.source, icons) {
        (Some(current), Some(next)) => Arc::ptr_eq(current, next),
        (None, None) => true,
        _ => false,
    };
    if unchanged {
        runtime.images.session_icons.packing = None;
        return;
    }
    let Some(icons) = icons else {
        install(runtime, None, None);
        return;
    };
    let mut packing = match runtime.images.session_icons.packing.take() {
        Some(packing) if Arc::ptr_eq(&packing.source, icons) => packing,
        _ => {
            let page = session_page(runtime);
            if inline_pack_fits(icons) {
                install(runtime, Some(icons), pack(icons, page));
                return;
            }
            let (sender, done) = crossbeam_channel::bounded(1);
            let source = Arc::clone(icons);
            let work = move || {
                let _ = sender.send(pack(&source, page));
            };
            #[cfg(not(target_arch = "wasm32"))]
            rayon::spawn(work);
            #[cfg(target_arch = "wasm32")]
            crate::browser_jobs::submit(crate::browser_jobs::Lane::Icons, work);
            Packing {
                source: Arc::clone(icons),
                done,
                ready: std::task::Poll::Pending,
            }
        }
    };
    packing.poll();
    match packing.ready {
        std::task::Poll::Ready(page) => install(runtime, Some(icons), page),
        std::task::Poll::Pending => runtime.images.session_icons.packing = Some(packing),
    }
}

impl Packing {
    /// Stage the result until a build checks its source. A failed worker supplies no page.
    fn poll(&mut self) {
        if self.ready.is_pending() {
            self.ready = match self.done.try_recv() {
                Ok(page) => std::task::Poll::Ready(page),
                Err(crossbeam_channel::TryRecvError::Empty) => std::task::Poll::Pending,
                Err(crossbeam_channel::TryRecvError::Disconnected) => std::task::Poll::Ready(None),
            };
        }
    }
}

impl SessionIconPage {
    /// Keep publication polling until the worker returns or disconnects.
    pub(super) fn packing_pending(&self) -> bool {
        self.packing.is_some()
    }

    /// Whether a build can install the pending icon set.
    pub(super) fn packing_ready(&mut self) -> bool {
        self.packing.as_mut().is_some_and(|packing| {
            packing.poll();
            packing.ready.is_ready()
        })
    }
}

/// Session slots follow the current static atlas.
fn session_page(runtime: &UiPresentationRuntime) -> u16 {
    (runtime.images.textures.dynamic_start() + ui_engine::pages::SESSION_ICON_PAGE) as u16
}

/// Install prepared meshes directly unless the atlas moved during packing.
fn install(
    runtime: &mut UiPresentationRuntime,
    icons: Option<&Arc<SessionIcons>>,
    packed: Option<PackedIcons>,
) {
    let page_index = session_page(runtime);
    let mut packed = icons.zip(packed);
    let models = packed
        .as_mut()
        .map(|(icons, packed)| {
            if packed.page_index != page_index {
                packed.rebase(page_index);
                block_cubes(icons, packed)
            } else {
                std::mem::take(&mut packed.models)
            }
        })
        .unwrap_or_default();
    let world_cells = packed
        .as_ref()
        .map(|(_, packed)| packed.world_cells())
        .unwrap_or_default();
    let (page, refs, sheets, thumbnails) = packed.map_or_else(Default::default, |(_, packed)| {
        let thumbnails = packed.thumbnails.into_values().flatten().collect();
        (Some(packed.page), packed.refs, packed.sheets, thumbnails)
    });
    let mut held_sprites = BTreeMap::new();
    if let Some(icons) = icons {
        let policy = device_policy();
        for (index, icon) in icons
            .icons
            .iter()
            .enumerate()
            .filter(|(_, icon)| valid_icon(icon, policy))
        {
            if let Some(source) = refs
                .get(&icon.identifier)
                .and_then(|variants| variants.get(&icon.metadata))
            {
                held_sprites
                    .entry(icon_key(*source))
                    .or_insert_with(|| HeldSprite {
                        index,
                        pixels: OnceLock::new(),
                        rejected: OnceLock::new(),
                    });
            }
        }
    }
    runtime.images.session_icons = SessionIconPage {
        source: icons.cloned(),
        refs,
        thumbnails,
        sheets,
        world_cells,
        held_sprites,
        held_meshes: Mutex::default(),
        models,
        page,
        generation: runtime.images.session_icons.generation.wrapping_add(1),
        packing: None,
    };
    dynamic_textures::rebuild(runtime);
}

/// Texels the set's valid icons and sheets cover with their gutters.
fn packed_texels(icons: &SessionIcons) -> u64 {
    let policy = device_policy();
    icons
        .icons
        .iter()
        .chain(&icons.block_sheets)
        .chain(icons.block_thumbnails.values())
        .filter(|icon| valid_icon(icon, policy))
        .map(|icon| u64::from(icon.width + GUTTER * 2) * u64::from(icon.height + GUTTER * 2))
        .sum()
}

/// Bounds page allocation and hashing using the same shelf plan as the eventual pack.
fn inline_pack_fits(icons: &SessionIcons) -> bool {
    if packed_texels(icons) > MAX_INLINE_PACK_TEXELS {
        return false;
    }
    let policy = device_policy();
    let ordered = ordered_icons(icons, policy);
    page_side(
        ordered.iter().map(|(icon, _)| [icon.width, icon.height]),
        policy,
    )
    .is_none_or(|side| u64::from(side) * u64::from(side) <= MAX_INLINE_PACK_TEXELS)
}

/// The session page's pixels and where each icon and block sheet landed on it.
struct PackedIcons {
    page_index: u16,
    models: BTreeMap<IconKey, Arc<UiMesh>>,
    page: UiTexturePage,
    refs: IconRefs,
    /// Second cells of the icons whose art differs in the world.
    world: IconRefs,
    sheets: IconRefs,
    /// Redrawn thumbnails, with the startup sprite each replaces as its variant.
    thumbnails: IconRefs,
}

impl PackedIcons {
    /// The same placements on UI page `page`.
    fn rebase(&mut self, page: u16) {
        for icon in self
            .refs
            .values_mut()
            .chain(self.world.values_mut())
            .chain(self.sheets.values_mut())
            .chain(self.thumbnails.values_mut())
            .flat_map(BTreeMap::values_mut)
        {
            icon.page = page;
        }
    }

    /// Each inventory cell with a separate world cell, and that cell.
    fn world_cells(&self) -> BTreeMap<IconKey, IconKey> {
        self.world
            .iter()
            .flat_map(|(identifier, variants)| {
                variants.iter().filter_map(move |(metadata, world)| {
                    let inventory = self.refs.get(identifier)?.get(metadata)?;
                    Some((icon_key(*inventory), icon_key(*world)))
                })
            })
            .collect()
    }
}

/// Each placed opaque block sheet's GUI cube, keyed by its item's flat thumbnail: the cube
/// replaces that sprite wherever JSON-UI draws the item, as vanilla block items' cubes do.
fn block_cubes(icons: &SessionIcons, packed: &PackedIcons) -> BTreeMap<IconKey, Arc<UiMesh>> {
    let mut models = BTreeMap::new();
    for sheet in &icons.block_sheets {
        let (Some(placed), Some(thumbnail)) = (
            packed
                .sheets
                .get(&sheet.identifier)
                .and_then(|variants| variants.get(&sheet.metadata)),
            packed
                .refs
                .get(&sheet.identifier)
                .and_then(|variants| variants.get(&sheet.metadata)),
        ) else {
            continue;
        };
        if icons.block_models.contains_key(&sheet.identifier) {
            continue;
        }
        if icons
            .block_material_flags
            .get(&sheet.identifier)
            .is_some_and(|flags| flags & assets::MATERIAL_FLAG_DISABLE_FACE_DIMMING != 0)
            || !ordinary_cube_sheet(&sheet.rgba8)
        {
            continue;
        }
        if let Some(mesh) = item_gui::cube(sheet_faces(*placed), Default::default()) {
            models.insert(icon_key(*thumbnail), mesh);
        }
    }
    models
}

/// What a cell of the session page is drawn as.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Cell {
    Inventory,
    World,
    BlockSheet,
    /// Replaces this startup icon sprite.
    Thumbnail(u32),
}

/// Whether the inventory shows texels of this cut-out icon that the world leaves empty.
fn differs_in_world(icon: &SessionIcon) -> bool {
    let faint = 1..render_model::HELD_SPRITE_MINIMUM_ALPHA;
    icon.rgba8
        .as_chunks::<4>()
        .0
        .iter()
        .any(|texel| faint.contains(&texel[3]))
}

/// Selects valid first occurrences, adds the world cells they need and sorts them all tallest
/// first for every packing plan.
fn ordered_icons(icons: &SessionIcons, policy: TexturePolicy) -> Vec<(&SessionIcon, Cell)> {
    let sheet_size = assets::BLOCK_ITEM_SHEET_SIZE.map(u32::from);
    // Tallest first keeps shelves dense; ties keep input order.
    // Invalid entries and later duplicates are dropped before sorting so they cannot size the page.
    let mut seen = std::collections::HashSet::new();
    let mut ordered = icons
        .icons
        .iter()
        .map(|icon| (icon, Cell::Inventory))
        .chain(
            icons
                .block_sheets
                .iter()
                .filter(|sheet| [sheet.width, sheet.height] == sheet_size)
                .map(|sheet| (sheet, Cell::BlockSheet)),
        )
        .chain(
            icons
                .block_thumbnails
                .iter()
                .map(|(&sprite, icon)| (icon, Cell::Thumbnail(sprite))),
        )
        .filter(|(icon, _)| valid_icon(icon, policy))
        .filter(|(icon, cell)| seen.insert((Arc::clone(&icon.identifier), icon.metadata, *cell)))
        .flat_map(|(icon, cell)| {
            let world = cell == Cell::Inventory
                && icons.cut_out.contains(&icon.identifier)
                && differs_in_world(icon);
            std::iter::once((icon, cell)).chain(world.then_some((icon, Cell::World)))
        })
        .collect::<Vec<_>>();
    ordered.sort_by_key(|(icon, _)| std::cmp::Reverse(icon.height));
    ordered
}

/// Shelf-packs icons and block sheets with a replicated gutter. When the set outgrows the largest
/// page, the largest icons are halved first (see [`fit`]); block sheets keep their exact size.
/// Whatever still does not fit, and sheets not shaped as `assets::BLOCK_ITEM_SHEET_SIZE`, are
/// left out.
fn pack(icons: &SessionIcons, page_index: u16) -> Option<PackedIcons> {
    #[cfg(test)]
    PACKS.with(|packs| packs.set(packs.get() + 1));
    let policy = device_policy();
    let ordered = ordered_icons(icons, policy);
    let sizes = ordered
        .iter()
        .map(|(icon, _)| [icon.width, icon.height])
        .collect::<Vec<_>>();
    let fixed = ordered
        .iter()
        .map(|(_, cell)| *cell == Cell::BlockSheet)
        .collect::<Vec<_>>();
    let shifts = fit::halvings(&sizes, &fixed, max_page_side(policy)?);
    let scaled = fit::scaled_sizes(&sizes, &shifts);
    let mut plan = ordered
        .into_iter()
        .zip(shifts)
        .zip(scaled)
        .map(|(((icon, cell), shift), size)| (icon, cell, shift, size))
        .collect::<Vec<_>>();
    // Tallest first after shrinking, matching the layout `fit` measured.
    plan.sort_by_key(|(_, _, _, size)| std::cmp::Reverse(size[1]));
    let side = page_side(plan.iter().map(|(_, _, _, size)| *size), policy)?;
    let mut rgba8 = vec![0u8; (side * side * 4) as usize];
    let mut refs: IconRefs = HashMap::new();
    let mut world: IconRefs = HashMap::new();
    let mut sheets: IconRefs = HashMap::new();
    let mut thumbnails: IconRefs = HashMap::new();
    let (mut cursor, mut row_height) = ([0u32; 2], 0u32);
    for (icon, cell, shift, [width, height]) in plan {
        let padded = [width + GUTTER * 2, height + GUTTER * 2];
        let (placements, variant) = match cell {
            Cell::Inventory => (&mut refs, icon.metadata),
            Cell::World => (&mut world, icon.metadata),
            Cell::BlockSheet => (&mut sheets, icon.metadata),
            Cell::Thumbnail(sprite) => (&mut thumbnails, sprite),
        };
        if placements
            .get(&icon.identifier)
            .is_some_and(|variants| variants.contains_key(&variant))
        {
            continue;
        }
        if cursor[0] + padded[0] > side {
            cursor = [0, cursor[1] + row_height];
            row_height = 0;
        }
        if cursor[1] + padded[1] > side {
            continue;
        }
        let shrunk = (shift > 0).then(|| fit::shrink(icon, shift));
        let pixels = shrunk
            .as_ref()
            .map_or(&*icon.rgba8, |(_, pixels)| pixels.as_slice());
        let minimum_alpha = match cell {
            Cell::Inventory => icons.cut_out.contains(&icon.identifier).then_some(1),
            Cell::World => Some(render_model::HELD_SPRITE_MINIMUM_ALPHA),
            Cell::BlockSheet | Cell::Thumbnail(_) => None,
        };
        for y in 0..padded[1] {
            let source_y = y.saturating_sub(GUTTER).min(height - 1);
            for x in 0..padded[0] {
                let source_x = x.saturating_sub(GUTTER).min(width - 1);
                let source = ((source_y * width + source_x) * 4) as usize;
                let target = (((cursor[1] + y) * side + cursor[0] + x) * 4) as usize;
                rgba8[target..target + 4].copy_from_slice(&pixels[source..source + 4]);
                if let Some(minimum_alpha) = minimum_alpha {
                    rgba8[target + 3] =
                        render_model::cut_out_alpha(rgba8[target + 3], minimum_alpha);
                }
            }
        }
        let [left, top] = [cursor[0] + GUTTER, cursor[1] + GUTTER];
        let placement = IconRef {
            color_mask: None,
            page: page_index,
            uv: [
                left as u16,
                top as u16,
                (left + width) as u16,
                (top + height) as u16,
            ],
            glint: false,
        };
        placements
            .entry(Arc::clone(&icon.identifier))
            .or_default()
            .insert(variant, placement);
        cursor[0] += padded[0];
        row_height = row_height.max(padded[1]);
    }
    let page = UiTexturePage::owned([side, side], rgba8.into()).ok()?;
    let mut packed = PackedIcons {
        page_index,
        models: BTreeMap::new(),
        page,
        refs,
        world,
        sheets,
        thumbnails,
    };
    packed.models = block_cubes(icons, &packed);
    Some(packed)
}

/// The largest square session page the device and UI atlas allow, a power of two.
fn max_page_side(policy: TexturePolicy) -> Option<u32> {
    let max_side = policy.max_side().min(render_model::MAX_UI_TEXTURE_SIDE);
    (max_side >= MIN_PAGE_SIDE).then(|| 1 << max_side.ilog2())
}

/// Grows the reserved page to the smallest bounded shelf layout containing the icon sizes.
fn page_side(sizes: impl Iterator<Item = [u32; 2]> + Clone, policy: TexturePolicy) -> Option<u32> {
    let max_side = max_page_side(policy)?;
    let mut side = MIN_PAGE_SIDE;
    loop {
        let (mut x, mut y, mut row) = (0, 0, 0);
        for [width, height] in sizes.clone() {
            let (width, height) = (width + GUTTER * 2, height + GUTTER * 2);
            if x + width > side {
                x = 0;
                y += row;
                row = 0;
            }
            x += width;
            row = row.max(height);
        }
        let widths_fit = sizes.clone().all(|[width, _]| width + GUTTER * 2 <= side);
        if (widths_fit && y + row <= side) || side == max_side {
            policy.page_bytes(side, side)?;
            return Some(side);
        }
        side = (side * 2).min(max_side);
    }
}

/// Validates source pixels and the padded physical extent before gutter arithmetic.
fn valid_icon(icon: &SessionIcon, policy: TexturePolicy) -> bool {
    policy.source_bytes(icon.width, icon.height, false) == Some(icon.rgba8.len())
        && icon
            .width
            .checked_add(GUTTER * 2)
            .zip(icon.height.checked_add(GUTTER * 2))
            .is_some_and(|(width, height)| policy.page_bytes(width, height).is_some())
}

#[cfg(test)]
thread_local! {
    /// Icon pages packed on this thread, so tests can tell the frame from a worker.
    static PACKS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[cfg(test)]
mod tests;

//! Native GUI geometry follows JSON-UI controls, not fixed-size baked thumbnails.

use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

use assets::{RuntimeAssets, RuntimeEntityAssets};
use render_model::UiTexturePage;
use ui::{
    RetainedDraw, SafeArea, TextEffects, UiLimits, UiMesh, UiNode, UiRect, UiScale, UiVisual,
};

use {
    super::{UiPresentationError, UiPresentationRuntime, item_gui, player_preview},
    ui::IconRef,
};

mod atlas;
mod block_models;
mod cosmetic_particles;
mod cosmetic_previews;
mod emote_previews;
mod fire;
mod held;
pub(super) mod hud_model;
mod live_equipment;
mod live_player;
#[cfg(debug_assertions)]
pub(super) use live_player::debug_digest;
mod npc_portrait;
mod pack_equipment;
mod player_layers;
mod preparation;
mod shield_icons;
pub(super) mod trim_icons;
mod world_shield;
pub use world_shield::WorldShieldArtwork;
mod world_trim;
pub use world_trim::WorldTrimArtwork;
mod sources;
use sources::{ModulatedMeshes, modulated};
pub(super) use sources::{ordinary_cube_sheet, sheet_faces};
#[cfg(test)]
mod cube_budget;
#[cfg(any(test, feature = "test-support"))]
pub mod test_support;
#[cfg(test)]
mod tests;

/// Reserved dynamic page offsets: original skin, then bounded model-source atlases.
pub(super) const SKIN_PAGE: usize = render_model::UI_PLAYER_SKIN_PAGE_OFFSET;
pub(super) const SELECTED_SKIN_PAGE: usize = render_model::UI_SELECTED_SKIN_PAGE_OFFSET;
pub(super) const MODEL_PAGE: usize = render_model::UI_MODEL_ATLAS_PAGE_OFFSET;
pub(super) const MODEL_PAGES: usize = render_model::MAX_UI_MODEL_ATLAS_PAGES;

/// Swaps sprites that have native models for their geometry. The player preview mesh is built
/// at most once, and only when a node `preview` targets shows the preview icon. Models with
/// overlapping faces retain their original sprite when faded so the control's opacity applies
/// once. `modulate` tints a mesh as [`modulated`] does.
fn replace_model_icons<'a>(
    nodes: &mut [UiNode],
    preview: Option<&PreviewTargets>,
    faded_thumbnails: &BTreeSet<IconKey>,
    player: impl FnOnce() -> Option<Arc<UiMesh>>,
    models: impl Fn(&IconKey) -> Option<&'a Arc<UiMesh>>,
    mut modulate: impl FnMut(&Arc<UiMesh>, [u8; 4], bool) -> Option<Arc<UiMesh>>,
) {
    let mut build_player = Some(player);
    let mut player = None;
    for (index, node) in nodes.iter_mut().enumerate() {
        let (key, color, glint) = match node.visual() {
            UiVisual::Sprite {
                texture_page,
                uv,
                color,
            } => ((*texture_page, *uv), *color, false),
            UiVisual::GlintSprite {
                texture_page,
                uv,
                color,
            } => ((*texture_page, *uv), *color, true),
            _ => continue,
        };
        if color[3] < u8::MAX && faded_thumbnails.contains(&key) {
            continue;
        }
        let mesh = if preview.is_some_and(|preview| preview.matches(index, key)) {
            if let Some(build) = build_player.take() {
                player = build();
            }
            player.as_ref()
        } else {
            models(&key)
        };
        let Some(mesh) = mesh.and_then(|mesh| modulate(mesh, color, glint)) else {
            continue;
        };
        *node = node.clone().with_visual(UiVisual::Mesh(mesh));
    }
}

pub(super) type IconKey = (u16, [u16; 4]);

/// The player-preview placeholders one mesh replaces: the HUD's own doll, or every other
/// screen's. The two pose the model differently, so neither may draw the other's mesh.
#[derive(Clone, Debug)]
struct PreviewTargets {
    key: IconKey,
    /// Frame node indices the HUD painted.
    hud: std::ops::Range<usize>,
    in_hud: bool,
}

impl PreviewTargets {
    /// Whether the node at `index` showing `key` is one of these placeholders.
    fn matches(&self, index: usize, key: IconKey) -> bool {
        key == self.key && self.hud.contains(&index) == self.in_hud
    }

    /// Whether the node at `index` still shows one of these placeholders.
    fn shows(&self, index: usize, visual: &UiVisual) -> bool {
        match visual {
            UiVisual::Sprite {
                texture_page, uv, ..
            }
            | UiVisual::GlintSprite {
                texture_page, uv, ..
            } => self.matches(index, (*texture_page, *uv)),
            _ => false,
        }
    }
}

pub(super) fn icon_key(icon: IconRef) -> IconKey {
    (icon.page, icon.uv)
}

#[derive(Default)]
pub(super) struct GuiModels {
    pub(super) shield_icons: shield_icons::ShieldIcons,
    pub(super) trim_icons: trim_icons::TrimIcons,
    pub(super) enabled: bool,
    #[cfg(test)]
    hud_cpu_reference: bool,
    pub(super) sources: PreparedGuiModels,
    pub(super) skin: Option<UiTexturePage>,
    pub(super) pack_equipment: pack_equipment::PackEquipment,
    live_player: live_player::LivePlayer,
    pub(super) live_equipment: live_equipment::LiveEquipment,
    pub(super) player_layers: player_layers::PlayerLayers,
    pub(super) hud_model: std::sync::Mutex<hud_model::HudModel>,
    /// A screen's live renderer draws beside the HUD doll with its own head turn.
    pub(super) screen_model: std::sync::Mutex<hud_model::HudModel>,
    /// The NPC an open dialogue shows, and its retained model.
    pub(super) npc_portrait: npc_portrait::NpcPortrait,
    portrait_model: std::sync::Mutex<hud_model::HudModel>,
    emote_previews: emote_previews::EmotePreviews,
    live_renderer_shown: std::sync::atomic::AtomicBool,
    /// Whether the last build drew the player model in any preview.
    player_model_drawn: std::sync::atomic::AtomicBool,
    /// Whether the last build drew it outside the HUD.
    screen_model_drawn: std::sync::atomic::AtomicBool,
    cosmetics: cosmetic_previews::Previews,
    pub(super) particles: cosmetic_particles::PreviewParticles,
    /// The last dressing of the player model, which an unchanged dressing repeats.
    pub(in super::super) dress_record: Option<super::player_preview::dress_reuse::DressRecord>,
    /// Dressings that ran rather than repeated.
    #[cfg(test)]
    pub(in super::super) dressings: usize,
    selected_held: [Option<held::SelectedModel>; 2],
    fire: fire::FireAtlas,
    /// Tinted copies of `models`, kept while frames draw them.
    modulated: std::sync::Mutex<ModulatedMeshes>,
}

/// Static item meshes and atlas pages prepared off the menu frame.
#[derive(Default)]
pub struct PreparedGuiModels {
    pub(super) shield: Option<Arc<shield_icons::Source>>,
    pub(super) color_masks: super::color_icons::MaskRefs,
    pub(super) pages: Vec<UiTexturePage>,
    pub(super) cape: Option<render_model::cape::CapeRig>,
    pub(super) models: BTreeMap<IconKey, Arc<UiMesh>>,
    pub(super) optional_models: BTreeSet<IconKey>,
    pub(super) faded_thumbnails: BTreeSet<IconKey>,
    pub(super) required_pages: usize,
    pub(super) textures: BTreeMap<atlas::TextureKey, IconRef>,
    held: held::HeldModels,
    pub(super) fallbacks: AtlasFallbacks,
    pub(super) hand_pivots: Option<[[f32; 3]; 2]>,
}

/// Sources left out of the full model atlas. Each keeps fallback artwork instead of failing
/// startup.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(super) struct AtlasFallbacks {
    /// Cube items that keep their resident thumbnail.
    pub(super) cubes: usize,
    /// Equipment textures without a GUI region; armor using one is not drawn on the doll.
    pub(super) equipment: usize,
    /// Held items that keep their resident sprite or ordinary model.
    pub(super) held: usize,
}

impl GuiModels {
    /// The retained model of the doll the HUD paints, or of the one an open screen paints,
    /// whichever renderer each uses.
    pub(super) fn doll_model(&self, in_hud: bool) -> &std::sync::Mutex<hud_model::HudModel> {
        if in_hud {
            &self.hud_model
        } else {
            &self.screen_model
        }
    }

    /// Every retained model a frame may place, the HUD's doll first.
    pub(super) fn skinned_models(&self) -> hud_model::SkinnedModels<'_> {
        let mut models = [&self.hud_model, &self.screen_model, &self.portrait_model]
            .into_iter()
            .chain(self.emote_previews.performers.iter().map(|one| &one.model));
        std::array::from_fn(|_| models.next().expect("one model for each skinned control"))
    }

    /// Clears selected hand models when their equipment catalog changes.
    pub(super) fn clear_selected_hands(&mut self) {
        self.selected_held = [None, None];
    }

    /// Drops optional block meshes and restores required pages. Returns whether anything was dropped;
    /// callers reinstall fire frames after a discard.
    fn discard_optional_models(&mut self, first: usize) -> bool {
        if self.sources.optional_models.is_empty() {
            return false;
        }
        self.sources.pages.truncate(self.sources.required_pages);
        for key in std::mem::take(&mut self.sources.optional_models) {
            self.sources.models.remove(&key);
            self.sources.faded_thumbnails.remove(&key);
        }
        self.sources.textures.retain(|_, icon| {
            let page = usize::from(icon.page);
            page < first + self.sources.required_pages || page >= first + MODEL_PAGES
        });
        self.fire.frames.clear();
        self.fire.pages_start = None;
        true
    }
}

/// Immutable UI addresses used to prepare item geometry on a worker.
pub struct GuiModelPreparation {
    icons: Option<Arc<assets::RuntimeIconCatalog>>,
    icon_refs: Option<Box<[IconRef]>>,
    first: u16,
    shield: Option<IconRef>,
}

impl UiPresentationRuntime {
    /// Captures stable atlas addresses without preparing any item geometry.
    pub fn gui_model_preparation(&self) -> GuiModelPreparation {
        GuiModelPreparation {
            icons: self.images.icon_catalog.clone(),
            icon_refs: self.images.icon_refs.clone(),
            first: (self.images.textures.dynamic_start() + MODEL_PAGE) as u16,
            shield: self.item_icon(assets::gui_item::SHIELD_IDENTIFIER, 0),
        }
    }

    /// Prepares item sources immediately for callers outside deferred startup.
    pub fn set_gui_models(
        &mut self,
        world: &RuntimeAssets,
        entities: &RuntimeEntityAssets,
    ) -> Result<(), UiPresentationError> {
        let prepared = self.gui_model_preparation().prepare(
            world,
            entities,
            self.preview.equipment_catalog.as_deref(),
        )?;
        self.install_gui_model_sources(prepared);
        Ok(())
    }

    /// Enables the menu's live avatar without preparing inventory item geometry.
    pub fn enable_player_preview(&mut self) {
        self.gui_models.enabled = true;
    }

    /// Installs item sources prepared on a worker without replacing the live menu avatar, and
    /// warns when a full model atlas left some sources on fallback artwork.
    pub fn install_gui_model_sources(&mut self, sources: PreparedGuiModels) {
        let fallbacks = sources.fallbacks;
        if fallbacks != AtlasFallbacks::default() {
            tracing::warn!(
                cubes = fallbacks.cubes,
                equipment = fallbacks.equipment,
                held = fallbacks.held,
                "GUI model atlas is full; affected items keep their sprites"
            );
        }
        self.gui_models.sources = sources;
        self.gui_models.shield_icons = Default::default();
        self.gui_models.clear_selected_hands();
        self.install_gui_fire();
        self.gui_models.enabled = true;
        self.place_pack_armor();
    }

    /// Reuses the retained page's digest when its pixels have not changed.
    pub(super) fn set_gui_skin(&mut self, skin: &[u8]) -> Option<[u8; 32]> {
        if !self.gui_models.enabled {
            return None;
        }
        let side = (skin.len() / 4).isqrt();
        if side == 0 || side * side * 4 != skin.len() {
            return None;
        }
        if let Some(page) = self
            .gui_models
            .skin
            .as_ref()
            .filter(|page| page.pixels() == skin)
        {
            return Some(page.identity());
        }
        let page = UiTexturePage::owned([side as u32; 2], Arc::from(skin)).ok()?;
        let identity = page.identity();
        self.gui_models.skin = Some(page);
        self.preview.preview_dirty = true;
        Some(identity)
    }

    /// Conversion happens after JSON-UI has resolved positions, visibility and clipping. The
    /// replacement keeps node identity, parents, bounds and ordering intact, including the cursor.
    #[cfg(test)]
    pub(super) fn apply_gui_models(&self, nodes: &mut [UiNode]) {
        let width = nodes
            .iter()
            .map(|node| node.bounds().max().x())
            .fold(1.0, f32::max);
        let height = nodes
            .iter()
            .map(|node| node.bounds().max().y())
            .fold(1.0, f32::max);
        self.apply_gui_models_in(
            nodes,
            super::rect(0.0, 0.0, width, height).unwrap(),
            SafeArea::ZERO,
            TextEffects::default(),
            0..0,
        );
    }

    /// Admits player geometry against the actual frame, measuring coalescing only near batch limits.
    /// Publishes whether a screen showed a live renderer, so the next frame can capture for it.
    /// `hud` holds the nodes the HUD painted, whose doll keeps its own pose.
    pub(super) fn apply_gui_models_in(
        &self,
        nodes: &mut [UiNode],
        viewport: UiRect,
        safe_area: SafeArea,
        effects: TextEffects<'_>,
        hud: std::ops::Range<usize>,
    ) {
        self.gui_models
            .live_renderer_shown
            .store(false, std::sync::atomic::Ordering::Relaxed);
        self.gui_models
            .player_model_drawn
            .store(false, std::sync::atomic::Ordering::Relaxed);
        self.gui_models
            .screen_model_drawn
            .store(false, std::sync::atomic::Ordering::Relaxed);
        // Node identities change between frames, so no model keeps another frame's controls.
        for model in self.gui_models.skinned_models() {
            model
                .lock()
                .unwrap_or_else(|error| error.into_inner())
                .clear_scopes();
        }
        self.apply_npc_portrait(nodes);
        if !self.gui_models.enabled {
            return;
        }
        let mut modulated_meshes = self
            .gui_models
            .modulated
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        replace_model_icons(
            nodes,
            None,
            &self.gui_models.sources.faded_thumbnails,
            || None,
            |key| {
                self.gui_models
                    .sources
                    .models
                    .get(key)
                    .or_else(|| self.images.session_icons.models.get(key))
            },
            |mesh, color, glint| modulated_meshes.get(mesh, color, glint),
        );
        self.gui_models
            .shield_icons
            .apply(nodes, &mut modulated_meshes);
        modulated_meshes.retain_drawn();
        drop(modulated_meshes);
        if let Some(key) = self.preview.player_preview_icon.map(icon_key) {
            let shared_hud = self.preview.player_preview_view == player_preview::PreviewView::Hud
                && self.preview.hud_preview_view == player_preview::PreviewView::Hud;
            // Screens draw over the HUD, so their doll is admitted first.
            for (in_hud, view) in [
                (false, self.preview.player_preview_view),
                (true, self.preview.hud_preview_view),
            ] {
                if shared_hud && !in_hud {
                    continue;
                }
                let targets = PreviewTargets {
                    key,
                    hud: if shared_hud {
                        0..nodes.len()
                    } else {
                        hud.clone()
                    },
                    in_hud,
                };
                self.apply_gui_player_model_in(nodes, viewport, safe_area, effects, &targets, view);
            }
        }
        self.apply_emote_previews(nodes);
        self.apply_cosmetic_gallery_models(nodes);
    }

    /// Admits the equipped character before optional gallery meshes consume the remaining budget.
    fn apply_gui_player_model_in(
        &self,
        nodes: &mut [UiNode],
        viewport: UiRect,
        safe_area: SafeArea,
        effects: TextEffects<'_>,
        targets: &PreviewTargets,
        view: player_preview::PreviewView,
    ) {
        let is_preview = |index: usize, visual: &UiVisual| targets.shows(index, visual);
        if !nodes
            .iter()
            .enumerate()
            .any(|(index, node)| is_preview(index, node.visual()))
        {
            return;
        }
        self.gui_models
            .player_model_drawn
            .store(true, std::sync::atomic::Ordering::Relaxed);
        if !targets.in_hud {
            self.gui_models
                .screen_model_drawn
                .store(true, std::sync::atomic::Ordering::Relaxed);
        }
        let live_renderer = view.draws_live_player();
        if live_renderer {
            self.gui_models
                .live_renderer_shown
                .store(true, std::sync::atomic::Ordering::Relaxed);
        }
        if self.doll_draws_captured_actor(view, targets.in_hud)
            || (live_renderer && self.gui_models.live_player.fresh && !self.hud_cpu_reference())
        {
            let instances = nodes
                .iter()
                .enumerate()
                .filter(|(index, node)| is_preview(*index, node.visual()))
                .count();
            let held = self.preview_held_models([true; 2]);
            let player = self.live_player_mesh(
                view,
                targets.in_hud,
                held,
                |cache, kept, indices, batches| {
                    let prospective = ui::UiTree::check_visual_budget_with_mesh(
                        nodes
                            .iter()
                            .enumerate()
                            .filter(|(index, node)| !is_preview(*index, node.visual()))
                            .map(|(_, node)| node.visual()),
                        indices,
                        batches,
                        instances,
                    );
                    match prospective {
                        Ok(bound) if bound <= UiLimits::MAX_DRAW_BATCHES => true,
                        Ok(_) => {
                            let Some(probe) = cache.batch_probe(kept) else {
                                return false;
                            };
                            let mut baseline = nodes.to_vec();
                            replace_model_icons(
                                &mut baseline,
                                Some(targets),
                                &self.gui_models.sources.faded_thumbnails,
                                || Some(probe),
                                |_| None,
                                modulated,
                            );
                            RetainedDraw::build(
                                &baseline,
                                viewport,
                                UiScale::default(),
                                safe_area,
                                effects,
                            )
                            .is_ok_and(|draw| {
                                draw.draw_list().batches.len() <= UiLimits::MAX_DRAW_BATCHES
                            })
                        }
                        Err(_) => false,
                    }
                },
            );
            if let Some(player) = player {
                let mut model = self
                    .gui_models
                    .doll_model(targets.in_hud)
                    .lock()
                    .unwrap_or_else(|error| error.into_inner());
                for (index, node) in nodes.iter_mut().enumerate() {
                    if !targets.shows(index, node.visual()) {
                        continue;
                    }
                    let (color, glint) = match node.visual() {
                        UiVisual::Sprite { color, .. } => (*color, false),
                        UiVisual::GlintSprite { color, .. } => (*color, true),
                        _ => continue,
                    };
                    let mesh = if glint {
                        modulated(&player, [255; 4], true)
                    } else {
                        Some(Arc::clone(&player))
                    };
                    if let Some(mesh) = mesh {
                        model.add_scope(node.id().get());
                        *node = node
                            .clone()
                            .with_visual(UiVisual::TintedMesh { mesh, color });
                    }
                }
            } else if live_renderer {
                // A completed empty actor draw must not reveal the placeholder player raster.
                for (index, node) in nodes.iter_mut().enumerate() {
                    if targets.shows(index, node.visual()) {
                        *node = node.clone().with_visual(UiVisual::None);
                    }
                }
            }
            return;
        }
        let Some(sources) = self.gui_player_sources(view) else {
            return;
        };
        let Some((body_indices, body_batches)) = sources.counts() else {
            return;
        };
        let held = self.preview_held_models([true; 2]);
        let instances = nodes
            .iter()
            .enumerate()
            .filter(|(index, node)| is_preview(*index, node.visual()))
            .count();
        let baseline_batches = std::cell::OnceCell::new();
        let admitted = [[true; 2], [true, false], [false, true], [false; 2]]
            .into_iter()
            .find(|mask| {
                let mut indices = body_indices;
                let mut batches = body_batches;
                let mut hand_batches = 0usize;
                for (index, model) in held.iter().enumerate() {
                    if mask[index]
                        && let Some(model) = model
                    {
                        let Some(next) = indices.checked_add(model.vertices.len()) else {
                            return false;
                        };
                        indices = next;
                        batches += 1;
                        hand_batches += 1;
                    }
                }
                if UiMesh::check_size(indices, indices, batches).is_err() {
                    return false;
                }
                let prospective = ui::UiTree::check_visual_budget_with_mesh(
                    nodes
                        .iter()
                        .enumerate()
                        .filter(|(index, node)| !is_preview(*index, node.visual()))
                        .map(|(_, node)| node.visual()),
                    indices,
                    batches,
                    instances,
                );
                match prospective {
                    Ok(bound) if bound <= UiLimits::MAX_DRAW_BATCHES => true,
                    Ok(_) => {
                        let actual = baseline_batches.get_or_init(|| {
                            let probe = sources.batch_probe()?;
                            let mut baseline = nodes.to_vec();
                            replace_model_icons(
                                &mut baseline,
                                Some(targets),
                                &self.gui_models.sources.faded_thumbnails,
                                || Some(probe),
                                |_| None,
                                modulated,
                            );
                            RetainedDraw::build(
                                &baseline,
                                viewport,
                                UiScale::default(),
                                safe_area,
                                effects,
                            )
                            .ok()
                            .map(|draw| draw.draw_list().batches.len())
                        });
                        actual.is_some_and(|actual| {
                            hand_batches
                                .checked_mul(instances)
                                .and_then(|extra| actual.checked_add(extra))
                                .is_some_and(|total| total <= UiLimits::MAX_DRAW_BATCHES)
                        })
                    }
                    Err(_) => false,
                }
            });
        let player = admitted.and_then(|mask| {
            let models =
                std::array::from_fn(|index| mask[index].then(|| held[index].clone()).flatten());
            let has_held = models.iter().any(Option::is_some);
            self.project_gui_player_mesh(&sources, models, view)
                .or_else(|| {
                    has_held
                        .then(|| self.project_gui_player_mesh(&sources, [const { None }; 2], view))
                        .flatten()
                })
        });
        replace_model_icons(
            nodes,
            Some(targets),
            &self.gui_models.sources.faded_thumbnails,
            || player,
            |_| None,
            modulated,
        );
    }

    /// Uses the captured pose's envelope when the renderer has a live actor to draw.
    pub(super) fn live_pair_bounds(&self) -> Option<player_preview::fitting::OrbitBounds> {
        self.gui_models
            .live_player
            .pair
            .or_else(|| self.preview.menu_preview_model.companion_bounds())
    }

    /// Whether a doll with `view` draws the captured actor from its bone palette.
    fn doll_draws_captured_actor(&self, view: player_preview::PreviewView, in_hud: bool) -> bool {
        use player_preview::PreviewView;
        let doll = match view {
            PreviewView::Hud => true,
            PreviewView::Doll { .. } | PreviewView::DollLook { .. } => {
                in_hud && self.gui_models.player_layers.has_layers()
            }
            PreviewView::Live { .. }
            | PreviewView::LiveDoll { .. }
            | PreviewView::SkinSelector { .. } => false,
        };
        doll && !self.hud_cpu_reference() && self.gui_models.live_player.body.geometry.is_some()
    }

    #[cfg(test)]
    fn gui_player_mesh(&self) -> Option<Arc<UiMesh>> {
        self.gui_player_mesh_with_held([true; 2])
    }

    /// Selects the explicitly materialized CPU witness only in conformance tests.
    fn hud_cpu_reference(&self) -> bool {
        #[cfg(test)]
        {
            self.gui_models.hud_cpu_reference
        }
        #[cfg(not(test))]
        {
            false
        }
    }

    /// Omits held geometry when it would exhaust the surrounding inventory or HUD frame.
    #[cfg(test)]
    fn gui_player_mesh_with_held(&self, include_held: [bool; 2]) -> Option<Arc<UiMesh>> {
        self.gui_player_mesh_with_models(self.preview_held_models(include_held))
    }

    /// Builds a test preview directly from prepared source layers and selected hand models.
    #[cfg(test)]
    fn gui_player_mesh_with_models(
        &self,
        held: [Option<player_preview::PreviewHeldModel>; 2],
    ) -> Option<Arc<UiMesh>> {
        let view = self.preview.player_preview_view;
        self.project_gui_player_mesh(&self.gui_player_sources(view)?, held, view)
    }

    /// The whole skin texture the player's model samples.
    fn skin_icon(&self) -> Option<IconRef> {
        self.skin_page_icon(SKIN_PAGE, self.gui_models.skin.as_ref()?)
    }

    /// The texture of the skin the menu model was built from.
    fn menu_skin_icon(&self) -> Option<IconRef> {
        match self.selected_skin() {
            Some(skin) => self.skin_page_icon(SELECTED_SKIN_PAGE, skin),
            None => self.skin_icon(),
        }
    }

    fn skin_page_icon(&self, offset: usize, page: &UiTexturePage) -> Option<IconRef> {
        let [width, height] = page.dimensions();
        Some(IconRef {
            color_mask: None,
            page: (self.images.textures.dynamic_start() + offset) as u16,
            uv: [0, 0, width.try_into().ok()?, height.try_into().ok()?],
            glint: false,
        })
    }

    /// Resolves unprojected skin, cape, armor and flame sources once for this frame.
    fn gui_player_sources(
        &self,
        view: player_preview::PreviewView,
    ) -> Option<player_preview::geometry::MeshSources<'_>> {
        let skin = if view == player_preview::PreviewView::Hud {
            self.skin_icon()?
        } else {
            self.menu_skin_icon()?
        };
        let armor = std::array::from_fn(|slot| {
            let texture = self.preview.player_preview_gear.armor[slot].as_ref()?;
            self.gui_models
                .trim_icons
                .region(texture)
                .or_else(|| self.gui_models.pack_equipment.region(slot))
                .or_else(|| {
                    let key = atlas::key([texture.width, texture.height], &texture.rgba);
                    self.gui_models.sources.textures.get(&key).copied()
                })
                .map(|icon| icon.with_glint(self.preview.player_preview_gear.armor_glint[slot]))
        });
        let unposed = [None; 6];
        // Only the HUD doll draws the live actor; other renderers pose the menu model.
        let live =
            (view == player_preview::PreviewView::Hud).then_some(&self.gui_models.live_player);
        let body = self
            .preview
            .menu_preview_model
            .vertices
            .as_deref()
            .filter(|_| live.is_none())
            .map(|vertices| (vertices, &unposed));
        #[cfg(test)]
        let body = live
            .and_then(|live| {
                Some((live.vertices.as_slice(), &live.parts))
                    .filter(|(vertices, _)| !vertices.is_empty())
            })
            .or(body);
        let cape = self
            .preview
            .menu_preview_model
            .cape_key
            .as_deref()
            .and_then(|key| {
                if self.preview.player_preview_gear.elytra.is_some() {
                    return None;
                }
                let vertices = if let Some(_live) = live {
                    #[cfg(not(test))]
                    {
                        return None;
                    }
                    #[cfg(test)]
                    {
                        let vertices = _live.cape_vertices.as_slice();
                        if vertices.is_empty() {
                            return None;
                        }
                        vertices
                    }
                } else {
                    player_preview::cape::rest_vertices()
                };
                self.menu_artwork_icon(key).map(|icon| (vertices, icon))
            });
        let mut sources = player_preview::geometry::MeshSources::new(
            body,
            skin,
            &self.preview.player_preview_gear,
            armor,
            self.gui_fire_frame(view),
            cape,
        );
        if live.is_none() {
            for layer in self.preview.menu_preview_model.layers.iter() {
                if let Some(icon) = self.menu_artwork_icon(&layer.key) {
                    sources = sources.with_attachment(
                        &layer.vertices,
                        layer.frame(icon, &self.time.clock),
                        None,
                    );
                }
            }
        }
        for &hat in &self.preview.menu_preview_model.cosmetics {
            let rig = render_model::hats::rig(hat);
            if rig.is_ground_effect() {
                continue;
            }
            let Some(icon) = self.menu_artwork_icon(&hat.texture_key()) else {
                continue;
            };
            let vertices = if let Some(_live) = live {
                #[cfg(not(any(test, feature = "test-support")))]
                {
                    &[][..]
                }
                #[cfg(any(test, feature = "test-support"))]
                {
                    _live.hat_vertices.get(&hat).map_or(&[][..], Vec::as_slice)
                }
            } else {
                self.gui_models.cosmetics.vertices(hat)
            };
            let offset = rig
                .companion()
                .and_then(|_| self.preview.menu_preview_model.companion_bounds())
                .and_then(|bounds| bounds.companion_offset(view));
            sources = sources.with_attachment(vertices, icon, offset);
        }
        // Particles follow the view they were last placed for.
        if view == self.preview.player_preview_view {
            sources = sources.with_particles(self.gui_models.particles.mesh.as_deref());
        }
        Some(sources)
    }

    /// Projects the prepared body and only the hand models admitted for this frame.
    fn project_gui_player_mesh(
        &self,
        sources: &player_preview::geometry::MeshSources<'_>,
        held: [Option<player_preview::PreviewHeldModel>; 2],
        view: player_preview::PreviewView,
    ) -> Option<Arc<UiMesh>> {
        let rig = self.preview.menu_preview_model.rig(
            self.preview.player_preview_pose.unwrap_or_default(),
            view,
            self.preview.player_preview_bob,
            held.each_ref().map(Option::is_some),
        );
        player_preview::geometry::mesh_from_sources(
            sources,
            rig,
            held.each_ref().map(Option::as_ref),
            true, // Current desktop default is the native Fancy material group.
            if view == player_preview::PreviewView::Hud {
                self.gui_models.live_player.overlay_color
            } else {
                [0.0; 4]
            },
        )
    }
}

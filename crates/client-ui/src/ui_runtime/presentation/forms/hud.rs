//! Projects the frame into the engine HUD: the [`json_ui::HudModel`] the templates bind, the native
//! renderers' captured paint, and the mod and preview renderers drawn ahead of the HUD's own.

use json_ui::vanilla::Reference;
use launcher::menu::settings_options::SettingId;
use std::{collections::BTreeSet, sync::Arc};

use json_ui::{Catalog, hud_context};
use ui::{UiNode, mod_hud::VanillaElement};
use ui_engine::{
    engine::screen::{CustomRenderer, PaintFrame},
    text_metrics::TextMetrics,
};
use ui_screens::{
    hud::HudInput, hud_placement::HudPlacement, hud_renderers::vignette::VignetteLight,
};

use super::super::{UiPresentationError, UiPresentationRuntime, hud_layout};
use super::preview_renderer::PreviewRenderer;
use crate::ui_runtime::{UiRuntime, presentation::frame_clock::FrameClock};

mod elements;
mod semantic;
mod shown;
use elements::Drawn;
pub(in crate::ui_runtime::presentation) use elements::HudElements;
pub(in crate::ui_runtime::presentation) use semantic::SemanticHud;
#[cfg(test)]
#[path = "hud/reference.rs"]
mod reference;
#[cfg(test)]
use super::super::HudFrame;
#[cfg(test)]
use semantic::world_text_lines_for_frame as world_text_lines;

#[cfg(test)]
mod cooldown_tests;
#[cfg(test)]
mod crosshair_tests;
#[cfg(test)]
mod hunger_control_tests;
#[cfg(test)]
mod mob_effects_tests;

/// Java's per-line chat background opacity.
#[cfg(test)]
const CHAT_BACKGROUND_OPACITY: f64 = 0.5;
/// Newest chat lines the controller keeps alive.
const MAX_CHAT_LINES: usize = 50;
/// The selected-item label shows for two seconds after the selection changes.
const ITEM_NAME_MILLIS: u64 = 2_000;

/// Whether server popups may show: spectators never see them, and a mode not yet known allows them.
fn popups_allowed(mode: Option<protocol::PlayerGameMode>) -> bool {
    mode != Some(protocol::PlayerGameMode::Spectator)
}

/// Resolves the HUD screens of `catalog` under every HUD placement on the calling thread, and
/// returns the textures their controls name.
pub(in crate::ui_runtime::presentation) fn prepare(catalog: &Arc<Catalog>) -> BTreeSet<String> {
    let base = ui_screens::settings_chat::with_message_width(
        hud_context(&ui_screens::menu_screens::retail_context()),
        1.0,
    );
    ui_screens::hud::prepared::prepare(
        catalog,
        ui_screens::hud_placement::HudPlacement::ALL
            .map(|placement| placement.placed(base.clone())),
    )
}

impl UiPresentationRuntime {
    /// Selects the same placement for HUD visibility and paint.
    pub(super) fn hud_placement(&self) -> HudPlacement {
        HudPlacement::from_settings(self.gameplay_settings())
            .with_touch_hotbar(self.screens.touch.enabled())
    }

    /// Hides this frame's crosshair, painted as `nodes`, where the HUD just painted a pack
    /// cursor over it. `screen` is the window's size in logical pixels.
    pub(in super::super) fn hide_cancelled_crosshair(
        &mut self,
        metrics: TextMetrics,
        screen: [f32; 2],
        nodes: &mut [UiNode],
    ) {
        let px = metrics.scale.get() * ui::FONT_DESIGN_PIXEL_TEXELS as f32;
        if self.hud.hud_painted == [true; 2]
            && self.screens.hud.hide_cancelled_cursors(screen, px, nodes)
        {
            self.hud.hud_elements.cancel_crosshair();
        }
    }

    /// The base HUD and its observations share visibility. Panels always hide the crosshair.
    fn hud_suppressed(&self, crosshair: bool) -> bool {
        self.hud_hidden_by_setting()
            || self.hud.hud_frame.death_screen
            || self.screens.mod_ui.mod_panel_open()
                && (crosshair || !self.screens.mod_ui.mod_panel_shows_gameplay_hud())
    }

    /// A retained layout may be covered by another scene. Use the frame's scene policy
    /// before checking the HUD renderer's additional chat restriction.
    fn shows_gameplay_hud(
        &mut self,
        player: &player_state::PlayerState,
        runtime: &UiRuntime,
    ) -> bool {
        use crate::ui_runtime::scene_stack::Scene;
        if self.hud_suppressed(false)
            || !runtime
                .scenes_in(player, self.scene_host(), &self.screen_settings())
                .visible_iter(false)
                .any(|scene| scene == Scene::Hud)
        {
            return false;
        }
        if !runtime.chat_focused() {
            return true;
        }
        let Some(renderer) = self.engine.as_deref() else {
            return true;
        };
        let placement = self.hud_placement();
        let options = self.screens.chat.settings.options();
        let context = self.screens.hud.context(
            renderer.context(),
            placement,
            options.chat_message_max_width(),
        );
        renderer
            .scene_settings(Reference::HudHudScreen.as_str(), &context)
            .renders(false)
    }

    fn hud_hidden_by_setting(&self) -> bool {
        self.screens
            .chat
            .settings
            .options()
            .value(SettingId::HideHud)
            != 0
    }

    /// Draw the gameplay HUD screen, or its crosshair overlay screen, through
    /// the engine; `Ok(false)` when the engine is not loaded.
    #[allow(clippy::too_many_arguments)]
    pub(in super::super) fn append_engine_hud(
        &mut self,
        player_runtime: &player_state::PlayerState,
        runtime: &UiRuntime,
        nodes: &mut Vec<UiNode>,
        next: &mut u32,
        metrics: TextMetrics,
        content: [f32; 2],
        crosshair: bool,
        native: &mut Option<ui_screens::hud_renderers::HudPaint>,
    ) -> Result<bool, UiPresentationError> {
        let pair = self.live_pair_bounds();
        let Some(renderer) = self.engine.as_deref() else {
            return Ok(false);
        };
        if self.hud_suppressed(crosshair) {
            self.hud.hud_elements.hide_all();
            return Ok(true);
        }
        let hidden = self.screens.mod_ui.hidden_hud_elements();
        self.screens.hud.hidden = hidden;
        let placement = self.hud_placement();
        let options = self.screens.chat.settings.options();
        let context = self.screens.hud.context(
            renderer.context(),
            placement,
            options.chat_message_max_width(),
        );
        let reference = if crosshair {
            Reference::HudCrosshairHudCrosshairScreen.as_str()
        } else {
            Reference::HudHudScreen.as_str()
        };
        if !renderer
            .scene_settings(reference, &context)
            .renders(crosshair || !runtime.chat_focused())
        {
            return Ok(true);
        }
        let frame = &self.hud.hud_frame;
        let clock = &self.time.clock;
        let catalog = renderer.catalog();
        let mut sidebar_shown = false;
        let mut position_shown = false;
        let model = if crosshair {
            None
        } else {
            let sidebar_key = (
                runtime.scoreboards().revision(),
                self.hud.scoreboard_owner_names.revision(),
                hidden.contains(VanillaElement::Sidebar),
            );
            let sidebar = self
                .hud
                .scoreboard
                .refresh(runtime.scoreboards(), &self.hud.scoreboard_owner_names);
            sidebar_shown = sidebar.is_some();
            let sidebar = sidebar.filter(|_| !sidebar_key.2);
            let mut changes = self.hud.hud_cache.refresh(
                player_runtime,
                runtime,
                frame,
                clock,
                sidebar,
                sidebar_key,
                options,
                hidden.contains(VanillaElement::StatusEffects),
                hidden.contains(VanillaElement::Position),
                renderer.catalog(),
            );
            position_shown = self.hud.hud_cache.position_shown();
            let touch_inventory = self.screens.touch.enabled();
            if self.hud.hud_cache.model.touch_inventory != touch_inventory {
                self.hud.hud_cache.model.touch_inventory = touch_inventory;
                changes.status = true;
            }
            Some((
                &self.hud.hud_cache.model,
                changes,
                options.value(SettingId::InterfaceOpacity),
            ))
        };
        let data =
            self.screens
                .hud
                .begin(model, &self.time.scene_clock, runtime.session_id(), catalog);
        // A pack can place native controls on either screen. Both read the same frame.
        let paint = native.get_or_insert_with(|| {
            hud_layout::capture_hud_paint(
                player_runtime,
                runtime,
                frame,
                clock,
                self.hud.hud_textures.as_ref(),
                self.screens.chat.settings.options(),
            )
        });
        let player_preview = frame.player_preview;
        // Packs may replace the native cursor renderer with ordinary image controls.
        // Gate the whole overlay so these controls obey the same camera and HUD settings.
        if crosshair && paint.crosshair.is_none() {
            self.hud
                .hud_elements
                .observe_crosshair(&[], None, false, [0., 0.]);
            return Ok(true);
        }
        let drawn_elements = (!crosshair).then(|| Drawn::of(paint, sidebar_shown, position_shown));
        let cursor = paint.crosshair;
        let light = paint.vignette;
        if !crosshair {
            // The separate overlay draws the crosshair; a HUD cursor can only hide it, in
            // `hide_cancelled_crosshair`.
            paint.crosshair = None;
        }
        // The HUD screen owns the vignette, so only its paint steps the light.
        let light_target = paint.vignette.filter(|_| !crosshair);
        paint.vignette = light_target.map(|target| self.hud.hud_vignette.advance(target));
        let effects = hidden.contains(VanillaElement::StatusEffects).then(|| {
            (
                std::mem::take(&mut paint.effects.icons),
                std::mem::take(&mut paint.java_effects),
            )
        });
        let hunger = hidden
            .contains(VanillaElement::Hunger)
            .then(|| paint.hunger.sprites.take());
        // A hidden crosshair still lays out, for its bounds, but none of its draws are kept.
        let hide_crosshair = crosshair && hidden.contains(VanillaElement::Crosshair);
        let rollback = (nodes.len(), *next);
        let drew = &self.hud.hud_renderers[usize::from(crosshair)];
        let renderers_unchanged = drew.preview == player_preview
            && (drew.view == Some(super::super::player_preview::PreviewView::Hud)
                || drew.pair == pair);
        let translate = |key: &str| runtime.translation(key);
        let preview_view = std::cell::Cell::new(None);
        let time = self.time.clock.engine();
        let mut preview = PreviewRenderer {
            pair,
            preview: player_preview,
            view: Some(&preview_view),
            ..PreviewRenderer::default()
        };
        let mut renderers: [&mut dyn CustomRenderer; 1] = [&mut preview];
        let mut paint_frame = PaintFrame {
            layouts: &mut self.text.layouts,
            font: &self.text.font,
            metrics,
            solid_page: self.images.solid_texture_page,
            safe_area: self.safe_area,
            content,
            translate: &translate,
            language: runtime.text_generation(),
            now: time.seconds(),
            nodes: &mut *nodes,
            next: &mut *next,
            renderers: &mut renderers,
        };
        let drawn = self.screens.hud.paint(
            renderer,
            HudInput {
                renderers_unchanged,
                crosshair,
                catalog,
                context: &context,
                data,
                paint,
                icons: if crosshair {
                    &[]
                } else {
                    &self.hud.hud_cache.icons
                },
            },
            &mut paint_frame,
        )?;
        // A draws-last overlay can also follow the main HUD.
        paint.crosshair = cursor;
        paint.vignette = light;
        if let Some((icons, java)) = effects {
            paint.effects.icons = icons;
            paint.java_effects = java;
        }
        if let Some(sprites) = hunger {
            paint.hunger.sprites = sprites;
        }
        let screen = if crosshair {
            &self.screens.hud.crosshair
        } else {
            &self.screens.hud.hud
        };
        if drawn.is_none() && screen.missing_root() {
            // Only a catalog or context change can supply the missing screen.
            time.holds_until(Some(f64::INFINITY));
        } else {
            time.holds_until(self.screens.hud.holds_until(renderer, crosshair));
            self.hud.hud_painted[usize::from(crosshair)] = true;
        }
        if hide_crosshair {
            nodes.truncate(rollback.0);
            *next = rollback.1;
        }
        let px = metrics.scale.get() * ui::FONT_DESIGN_PIXEL_TEXELS as f32;
        if crosshair {
            let hud_origin = [self.safe_area.left(), self.safe_area.top()].map(|inset| inset / px);
            self.hud.hud_elements.observe_crosshair(
                self.screens.hud.crosshair.nodes(),
                self.screens.hud.elements[VanillaElement::Crosshair.index()].bounds,
                true,
                hud_origin,
            );
        } else if let Some(drawn_elements) = drawn_elements {
            let main = VanillaElement::Health.index()..=VanillaElement::Actionbar.index();
            self.hud.hud_elements.states[main.clone()]
                .copy_from_slice(&self.screens.hud.elements[main]);
            let effects = self.screens.hud.effect_bounds();
            self.hud.hud_elements.observe_hud(
                self.screens.hud.hud.shared_nodes(),
                &drawn_elements,
                effects.map(|bounds| bounds.map(|edge| edge / px)),
            );
            if drawn.is_some() {
                self.hud.hud_cache.layout = semantic::LayoutState::Painted;
            }
            // Touch selects hotbar slots through the HUD's own laid-out cells.
            self.screens.touch.hud = drawn;
        }
        // A reused paint ran no player renderer; the pose it asked for still holds.
        let reused = self.screens.hud.reused(crosshair);
        let drew = &mut self.hud.hud_renderers[usize::from(crosshair)];
        if !reused {
            drew.view = preview_view.get();
        }
        drew.preview = player_preview;
        drew.pair = pair;
        if let Some(view) = drew.view {
            self.preview.hud_preview_view = view;
            self.preview.player_preview_view = view;
        }
        Ok(true)
    }
}

impl UiPresentationRuntime {
    /// The vignette's light after one more HUD paint at `now_millis`, or none while it draws none.
    fn next_vignette(&self, now_millis: u64) -> Option<(VignetteLight, f32)> {
        let clock = FrameClock::new(now_millis);
        let options = self.screens.chat.settings.options();
        let target = hud_layout::vignette_target(&self.hud.hud_frame, &clock, options)?;
        let mut light = self.hud.hud_vignette;
        let next = light.advance(target);
        Some((light, next))
    }

    /// Whether the last build's HUD paints, painted again at `now_millis`, would step their
    /// hunger rows and vignette without drawing them differently.
    pub(in super::super) fn native_hud_holds(&mut self, now_millis: u64) -> bool {
        let [hud, _] = self.hud.hud_painted;
        let next = hud.then(|| self.next_vignette(now_millis)).flatten();
        self.hud.hud_renderers[0].predicted_light = next.map(|(light, _)| light);
        self.native_pixels_hold(next.map(|(_, value)| value))
    }

    /// Predict native output without committing a skipped frame's light or hunger.
    pub(in super::super) fn native_pixels_hold_at(&self, now_millis: u64) -> bool {
        self.native_pixels_hold(self.next_vignette(now_millis).map(|(_, value)| value))
    }

    /// Compares the predicted light and hunger with both retained paints.
    fn native_pixels_hold(&self, light: Option<f32>) -> bool {
        let [hud, crosshair] = self.hud.hud_painted;
        (!hud || self.screens.hud.native_paint_holds(false, light))
            && (!crosshair || self.screens.hud.native_paint_holds(true, None))
    }

    /// Whether the last build kept each HUD paint to repeat; one drawing an animation that changes
    /// every frame is not kept.
    pub(in super::super) fn hud_paints_kept(&self) -> bool {
        self.engine.as_deref().is_none_or(|engine| {
            [false, true].into_iter().all(|crosshair| {
                !self.hud.hud_painted[usize::from(crosshair)]
                    || self.screens.hud.holds_until(engine, crosshair).is_some()
            })
        })
    }

    /// Ticks held HUD animations at `now_millis` without drawing; `false` when a paint would now
    /// draw differently. Idempotent at the same `now_millis`, so a check build or animation
    /// rebuild may follow immediately.
    pub(in super::super) fn hud_animations_hold(&self, now_millis: u64) -> bool {
        let Some(engine) = self.engine.as_deref() else {
            return !self.hud.hud_painted.contains(&true);
        };
        // The time the paints would have read, as `EngineTime` gives it.
        let seconds = now_millis as f64 / 1_000.0;
        for crosshair in [false, true] {
            if self.hud.hud_painted[usize::from(crosshair)]
                && !self
                    .screens
                    .hud
                    .repeat_settled_animations(engine, crosshair, seconds)
            {
                return false;
            }
        }
        for (record, fired) in [&self.hud.modal_animation, &self.hud.toast_animation]
            .into_iter()
            .flatten()
        {
            let mut animator = engine.animator();
            let events = animator.pending_events();
            if animator.events_fired() != *fired
                || !animator.can_replay(record)
                || !animator.replay(record, seconds)
                || animator.pending_events() != events
            {
                return false;
            }
        }
        true
    }

    /// Commit the native updates predicted for this repeat after replay succeeds.
    pub(in super::super) fn finish_repeated_hud_paints(&mut self) {
        let painted = self.hud.hud_painted;
        for crosshair in [false, true] {
            if painted[usize::from(crosshair)] {
                self.screens.hud.repeat_settled_hunger(crosshair);
            }
        }
        if let Some(light) = self.hud.hud_renderers[0].predicted_light.take() {
            self.hud.hud_vignette = light;
        }
    }
}

/// What the presentation's own renderers drew one HUD screen from, and the player pose its
/// player renderer asked for, so an unchanged paint can be reused.
#[derive(Default)]
pub(in crate::ui_runtime::presentation) struct HudRendererInputs {
    predicted_light: Option<VignetteLight>,
    preview: Option<ui::IconRef>,
    pub(in crate::ui_runtime::presentation) pair:
        Option<super::super::player_preview::fitting::OrbitBounds>,
    view: Option<super::super::player_preview::PreviewView>,
}

#[cfg(any(test, feature = "test-support"))]
impl UiPresentationRuntime {
    /// The engine HUD's last laid-out draw nodes, in GUI px.
    pub fn hud_draw_nodes(&self) -> &[json_ui::DrawNode] {
        self.screens.hud.hud.nodes()
    }

    /// Bind+layout passes the engine HUD ran.
    pub fn hud_passes(&self) -> usize {
        self.screens.hud.hud.passes
    }

    /// Paints the engine HUD and its crosshair overlay ran rather than reused:
    /// `[hud, crosshair]`.
    pub fn hud_paints(&self) -> [usize; 2] {
        self.screens.hud.paints()
    }

    /// Drops the engine HUD's retained paints, so the next frame paints both screens in full.
    pub fn forget_hud_paints(&mut self) {
        self.screens.hud.forget_paints();
    }

    /// The engine HUD's painted sprite paths that resolve to no texture source.
    pub fn hud_unresolved_sprites(&self) -> Vec<String> {
        let Some(engine) = self.engine.as_deref() else {
            return Vec::new();
        };
        let atlas = engine.textures.lock();
        let view = ui_engine::textures::Textures {
            assets: engine.assets(),
            set: &engine.textures,
            atlas: &atlas,
            images: None,
        };
        let mut missing: Vec<String> = self
            .hud_draw_nodes()
            .iter()
            .filter(|node| node.alpha > 0.0)
            .filter_map(|node| match &node.draw {
                json_ui::Draw::Sprite { texture, .. } => Some(texture.clone()),
                _ => None,
            })
            .filter(|texture| view.sprite(texture).is_none())
            .collect();
        missing.sort();
        missing.dedup();
        missing
    }

    /// A draw node's fade multiplier at `now`, under this frame's clocks,
    /// sampled by a fresh animator so it runs from the node's creation clock.
    pub fn hud_fade(&self, node: &json_ui::DrawNode, now: f64) -> f32 {
        let clocks = Some(self.screens.hud.clocks());
        let opacity = node
            .animate(&mut json_ui::Animator::new(), now, clocks, None)
            .opacity;
        if node.alpha > 0.0 {
            opacity / node.alpha
        } else {
            opacity
        }
    }
}

#[cfg(test)]
#[path = "hud/cache_tests.rs"]
mod cache_tests;

#[cfg(test)]
#[path = "hud/texture_metadata_tests.rs"]
mod texture_metadata_tests;

#[cfg(test)]
#[path = "hud/life_state_tests.rs"]
mod life_state_tests;

#[cfg(test)]
impl UiPresentationRuntime {
    /// Semantic component constructions, ordered as `HudChanges::components`.
    pub(in crate::ui_runtime::presentation) fn hud_component_constructions(
        &self,
    ) -> [usize; json_ui::HudChanges::COUNT] {
        self.hud.hud_cache.constructions
    }
}

//! OreUI owns every menu route except invites and a disconnect over the session, which draw through
//! vanilla's screens so resource packs restyle them.

use std::sync::Arc;

use json_ui::ViewState;
use ui::{UiNode, UiRect};

use super::super::{UiPresentationError, UiPresentationRuntime, rect};
use super::menu_sounds::MenuSounds;
use super::preview_renderer::PreviewRenderer;
use crate::ui_runtime::UiRuntime;
use launcher::menu::{MenuAction, MenuScreen, MenuView, flow::MenuInputOwner};
use ui_engine::engine::{self, screen::PaintFrame};
use ui_engine::frame::EngineFrame;
use ui_engine::scroll::ScrollArea;
use ui_engine::text_metrics::TextMetrics;
use ui_screens::menu_renderers::MenuRenderer;
use ui_screens::menu_screens;
use ui_screens::regions::window_rect;

const MODAL_POPUP: &str = "popup_dialog.modal_dialog_popup";

/// Whether OreUI draws `dialog` itself, in a session too.
fn has_native_dialog(dialog: Option<launcher::menu::MenuDialog>) -> bool {
    matches!(
        dialog,
        Some(
            launcher::menu::MenuDialog::Accounts
                | launcher::menu::MenuDialog::Exit
                | launcher::menu::MenuDialog::MinecraftImport
        )
    )
}

/// OreUI's route for a session screen the active pack left unpaintable: the pause menu for an
/// invite, and the launcher's own disconnect or progress, so the player always has a way out.
fn oreui_stand_in(view: &MenuView) -> MenuView {
    let mut stand_in = view.clone();
    if view.disconnect_message.is_some() {
        stand_in.over_world = false;
        stand_in.screen = MenuScreen::Home;
    } else {
        stand_in.screen = MenuScreen::Pause;
    }
    stand_in
}

/// A menu frame's hit targets and, for hover next frame, their region keys.
type MenuHits = (Vec<(MenuAction, UiRect)>, Vec<(MenuAction, String)>);

impl UiPresentationRuntime {
    /// Draw the visible menu and return its window-logical hit targets.
    pub fn append_menu(
        &mut self,
        runtime: &UiRuntime,
        nodes: &mut Vec<UiNode>,
        next: &mut u32,
        metrics: TextMetrics,
        width: f32,
        height: f32,
    ) -> Result<Vec<(MenuAction, UiRect)>, UiPresentationError> {
        self.preview.menu_preview.begin_frame(
            self.menu
                .menu_view
                .as_ref()
                .filter(|view| view.visible)
                .map(|view| view.screen),
        );
        if self
            .menu
            .menu_view
            .as_ref()
            .is_some_and(|view| view.popup_open())
        {
            self.preview.menu_preview.revoke_capture();
        }
        self.projections.menu_focus_context = None;
        self.projections.menu_focus.clear();
        self.projections.menu_focus_geometry.clear();
        self.projections.menu_focus_landmarks.clear();
        self.projections.oreui_slider_tracks.clear();
        self.projections.oreui_settings_input = false;
        let Some(mut view) = self.menu.menu_view.take() else {
            return Ok(Vec::new());
        };
        self.begin_menu_caret(Arc::make_mut(&mut view));
        if view.screen == MenuScreen::Death {
            Arc::make_mut(&mut view).death_reason = runtime.death_reason().to_owned();
        }
        let shown = view.as_ref();
        self.menu.menu_scrolls.begin_frame(format!(
            "{:?}/{:?}/{:?}",
            shown.screen, shown.server_tab, shown.profile_tab
        ));
        self.menu
            .menu_scrolls
            .begin_page(shown.settings.section, oreui::SETTINGS_SIDEBAR_SCROLL_KEY);
        self.menu.menu_scrolls.clear_areas();
        let result = if !shown.visible {
            Ok(Vec::new())
        } else if shown.touch_editor_uncovered() {
            self.append_touch_editor(runtime, shown, nodes, next, metrics, [width, height])
                .map(|()| Vec::new())
        } else if let Some(preview) = shown.touch_layout_preview() {
            let size = [width, height];
            self.append_touch_layout_preview(runtime, shown, preview, nodes, next, metrics, size)
        } else {
            self.append_visible_menu(runtime, shown, nodes, next, metrics, [width, height])
        };
        if shown.popup_open() {
            self.preview.menu_preview.control = None;
            self.preview.menu_preview.revoke_capture();
        }
        if result.is_ok() && shown.visible {
            self.projections.menu_focus_context = Some((shown.screen, shown.popup_open()));
        }
        self.menu.menu_view = Some(view);
        result
    }

    /// Draws `view` through its owner. A session screen that cannot paint must not fail the frame:
    /// the last one would stay up with its stale controls.
    fn append_visible_menu(
        &mut self,
        runtime: &UiRuntime,
        view: &MenuView,
        nodes: &mut Vec<UiNode>,
        next: &mut u32,
        metrics: TextMetrics,
        size: [f32; 2],
    ) -> Result<Vec<(MenuAction, UiRect)>, UiPresentationError> {
        if let Some(hits) = self.append_oreui_menu(runtime, view, nodes, next, metrics, size)? {
            return Ok(hits);
        }
        if let Some(hits) = self.append_session_screen(runtime, view, nodes, next, metrics, size) {
            return Ok(hits);
        }
        let stand_in = oreui_stand_in(view);
        let hits = self.append_oreui_menu(runtime, &stand_in, nodes, next, metrics, size)?;
        Ok(hits.unwrap_or_default())
    }

    /// Draws an OreUI route and the popup over it; `None` when OreUI does not own `view`.
    fn append_oreui_menu(
        &mut self,
        runtime: &UiRuntime,
        view: &MenuView,
        nodes: &mut Vec<UiNode>,
        next: &mut u32,
        metrics: TextMetrics,
        size: [f32; 2],
    ) -> Result<Option<Vec<(MenuAction, UiRect)>>, UiPresentationError> {
        let portrait = [
            &view.feeds.profile.picture_path,
            &view.feeds.home.persona_head,
        ]
        .into_iter()
        .find_map(|path| self.menu.menu_artwork.refs.get(path).copied());
        let Some(mut hits) =
            self.append_oreui_screen(view, nodes, next, metrics, size, portrait, &|key| {
                runtime.translation(key)
            })?
        else {
            return Ok(None);
        };
        let mut keys = Vec::new();
        let popup = self.append_dialog(
            runtime,
            view,
            &ViewState::default(),
            nodes,
            next,
            metrics,
            size,
        );
        if let Some(popup) = popup {
            (hits, keys) = popup;
            self.projections.oreui_slider_tracks.clear();
            self.projections.oreui_settings_input = false;
            self.projections.menu_focus_geometry.clear();
            self.projections.menu_focus_landmarks.clear();
        }
        if view.dialog.is_some() {
            if !view.out_of_game() || has_native_dialog(view.dialog) {
                self.projections.menu_focus.clear();
            }
            self.projections.menu_focus_geometry.clear();
            self.projections.menu_focus_landmarks.clear();
            self.projections.oreui_slider_tracks.clear();
            self.projections.oreui_settings_input = false;
        }
        self.screens.menu_keys = keys;
        Ok(Some(hits))
    }

    /// Draws the vanilla screen a session menu opens and the popup over it; `None`, with nothing
    /// drawn, when the engine or the active pack cannot paint it.
    fn append_session_screen(
        &mut self,
        runtime: &UiRuntime,
        view: &MenuView,
        nodes: &mut Vec<UiNode>,
        next: &mut u32,
        metrics: TextMetrics,
        [width, height]: [f32; 2],
    ) -> Option<Vec<(MenuAction, UiRect)>> {
        let renderer = self.engine.as_deref()?;
        let translate = |key: &str| runtime.translation(key);
        let screen = menu_screens::screen_data(view, &translate)?;
        // Last frame's region keys carry the launcher's hover/press/focus.
        let key_of = |action: Option<MenuAction>| {
            let action = action?;
            self.screens
                .menu_keys
                .iter()
                .find(|(candidate, _)| *candidate == action)
                .map(|(_, key)| key.clone())
        };
        let scroll = self
            .menu
            .menu_scrolls
            .offsets()
            .iter()
            .map(|(key, offset)| (key.clone(), f64::from(*offset)))
            .collect();
        let state = ViewState {
            scroll,
            hovered: key_of(view.hovered).or_else(|| key_of(view.focused_action)),
            pressed: key_of(view.pressed),
            ..ViewState::default()
        };
        // A popup alone takes the input and may hide the screen it covers.
        if !renderer
            .scene_settings(screen.reference, &screen.context)
            .renders(!view.popup_open())
        {
            let (hits, keys) =
                self.append_dialog(runtime, view, &state, nodes, next, metrics, [width, height])?;
            self.screens.menu_keys = keys;
            return Some(hits);
        }
        let art = engine::ScreenArt {
            pointer: self.preview.menu_preview.pointer.map(|point| {
                let gui_pixel = metrics.scale.get() * ui::FONT_DESIGN_PIXEL_TEXELS as f32;
                [
                    (point.x() - self.safe_area.left()) / gui_pixel,
                    (point.y() - self.safe_area.top()) / gui_pixel,
                ]
            }),
            images: Some(&self.menu.menu_artwork.refs),
            clocks: Some(&self.time.scene_clock),
            ..engine::ScreenArt::default()
        };
        let mut menu = MenuRenderer {
            // The gamerpic, else the rendered persona head.
            portrait: [
                launcher::menu::profile::current_picture(view).unwrap_or_default(),
                &view.feeds.home.persona_head,
            ]
            .into_iter()
            .find_map(|path| self.menu.menu_artwork.refs.get(path).copied()),
        };
        let preview_view = std::cell::Cell::new(None);
        let preview_control = std::cell::Cell::new(None);
        let mut preview = PreviewRenderer {
            pair: self.preview.menu_preview_model.companion_bounds(),
            preview: self.hud.hud_frame.player_preview,
            view: Some(&preview_view),
            control: Some(&preview_control),
            rotation: self.preview.menu_preview.rotation(),
        };
        let rollback = (nodes.len(), *next);
        let mut paint_frame = PaintFrame {
            layouts: &mut self.text.layouts,
            font: &self.text.font,
            metrics,
            solid_page: self.images.solid_texture_page,
            safe_area: self.safe_area,
            content: [width, height],
            translate: &translate,
            language: runtime.text_generation(),
            now: self.time.clock.seconds(),
            nodes: &mut *nodes,
            next: &mut *next,
            renderers: &mut [&mut menu, &mut preview],
        };
        let frame = match renderer.render_screen(
            screen.reference,
            &screen.data,
            &screen.context,
            &state,
            art,
            &mut paint_frame,
        ) {
            Ok(Some(frame)) => frame,
            failed => {
                nodes.truncate(rollback.0);
                *next = rollback.1;
                self.screens
                    .paint_failures
                    .log_undrawn(screen.reference, failed.err());
                return None;
            }
        };
        if let Some(request) = preview_view.get() {
            self.preview.player_preview_view =
                self.preview.screen_turn.view(request, &self.time.clock);
        }
        let origin = [self.safe_area.left(), self.safe_area.top()];
        if !view.popup_open()
            && let Some(mut control) = preview_control.get()
            && let Ok(bounds) = rect(
                control.bounds.min().x() + origin[0],
                control.bounds.min().y() + origin[1],
                control.bounds.max().x() + origin[0],
                control.bounds.max().y() + origin[1],
            )
        {
            control.bounds = frame
                .hits
                .iter()
                .rev()
                .find_map(|region| {
                    (region.enabled && region.widget.gesture.as_deref() == Some("button.turn_doll"))
                        .then(|| window_rect(region, frame.scale, origin))
                        .flatten()
                })
                .unwrap_or(bounds);
            self.preview.menu_preview.control = Some(control);
        }
        let mut hits = Vec::new();
        let mut keys = Vec::new();
        for region in json_ui::focus_order(&frame.hits) {
            if let Some(action) = menu_screens::action_for(view, region) {
                self.projections.menu_focus.push(action);
                keys.push((action, region.key.clone()));
            }
        }
        let focused_key = keys.iter().find_map(|(action, key)| {
            (Some(*action) == view.focused_action).then_some(key.as_str())
        });
        self.menu
            .menu_scrolls
            .reveal_engine_focus(view.focused_action, focused_key, &frame);
        self.menu
            .menu_scrolls
            .set_areas(scroll_areas(&frame, origin));
        let mut sounds = Vec::new();
        for region in frame.hits.iter().filter(|region| region.enabled) {
            if let Some(action) = menu_screens::action_for(view, region)
                && let Some(bounds) = window_rect(region, frame.scale, origin)
            {
                hits.push((action, bounds));
                if !keys.iter().any(|(candidate, _)| *candidate == action) {
                    keys.push((action, region.key.clone()));
                }
                sounds.extend(region.sound.clone().map(|sound| (action, sound)));
            }
        }
        self.screens.menu_sounds = MenuSounds::Declared(sounds);
        // An owned dialog or the join's trust question takes all input over its screen.
        if let Some(popup) =
            self.append_dialog(runtime, view, &state, nodes, next, metrics, [width, height])
        {
            (hits, keys) = popup;
            self.projections.menu_focus = hits.iter().map(|(action, _)| *action).collect();
        }
        self.screens.menu_keys = keys;
        Some(hits)
    }
}

impl UiPresentationRuntime {
    /// The popup that owns `view`'s input, drawn over its screen with the only hit targets that
    /// then count; `None` when the screen layer itself owns it.
    #[allow(clippy::too_many_arguments)]
    fn append_dialog(
        &mut self,
        runtime: &UiRuntime,
        view: &MenuView,
        state: &ViewState,
        nodes: &mut Vec<UiNode>,
        next: &mut u32,
        metrics: TextMetrics,
        [width, height]: [f32; 2],
    ) -> Option<MenuHits> {
        let owner = view.input_owner();
        let dialog = match owner {
            MenuInputOwner::Dialog(dialog) => Some(dialog),
            MenuInputOwner::ServerTrust | MenuInputOwner::JoinRequest => None,
            MenuInputOwner::SignIn
            | MenuInputOwner::Disconnect
            | MenuInputOwner::RealmMembership
            | MenuInputOwner::Screen => return None,
        };
        if has_native_dialog(dialog) {
            self.screens.menu_sounds = MenuSounds::OreUi;
            let rollback = (nodes.len(), *next);
            let drawn = if dialog == Some(launcher::menu::MenuDialog::MinecraftImport) {
                self.append_oreui_minecraft_import(view, nodes, next, metrics, [width, height])
            } else if dialog == Some(launcher::menu::MenuDialog::Exit) {
                self.append_oreui_exit(view, nodes, next, metrics, [width, height], &|key| {
                    runtime.translation(key)
                })
            } else {
                self.append_oreui_accounts(view, nodes, next, metrics, [width, height])
            };
            return Some(match drawn {
                Ok(hits) => (hits, Vec::new()),
                Err(error) => {
                    nodes.truncate(rollback.0);
                    *next = rollback.1;
                    self.screens
                        .paint_failures
                        .log(&format!("{owner:?}"), &error);
                    (Vec::new(), Vec::new())
                }
            });
        }
        let rollback = (nodes.len(), *next);
        let translate = |key: &str| runtime.translation(key);
        let popup = match dialog {
            Some(dialog) => launcher::menu::dialogs::dialog(view, dialog, &translate),
            None if owner == MenuInputOwner::ServerTrust => {
                let prompt = view.server_trust_prompt()?;
                launcher::menu::dialogs::server_trust(&prompt.url, &translate)
            }
            None => launcher::menu::dialogs::join_request(view.join_request_prompt()?, &translate),
        };
        if view.out_of_game() {
            return Some(
                match self.append_oreui_popup(view, &popup, nodes, next, metrics, [width, height]) {
                    Ok(hits) => (hits, Vec::new()),
                    Err(error) => {
                        nodes.truncate(rollback.0);
                        *next = rollback.1;
                        self.screens
                            .paint_failures
                            .log(&format!("{owner:?}"), &error);
                        (Vec::new(), Vec::new())
                    }
                },
            );
        }
        let Some(renderer) = self.engine.as_deref() else {
            return Some((Vec::new(), Vec::new()));
        };
        let (confirm, dismiss) = (popup.confirm, popup.dismiss);
        // A question with one answer has no second label to show.
        let only = popup.button2.is_empty().then(|| popup.button1.clone());
        let model = json_ui::FormModel::Modal(json_ui::ModalForm {
            title: popup.title,
            body: popup.body,
            button1: popup.button1,
            button2: popup.button2,
        });
        let context = json_ui::form_context(&model, &menu_screens::retail_context());
        let mut data = json_ui::form_data_source(&model, &context);
        let context = match only {
            Some(label) => json_ui::single_button_modal(context, &mut data, &label),
            None => context,
        };
        let reference = if dialog
            == Some(launcher::menu::MenuDialog::SettingsSupport(
                launcher::menu::settings_support::SupportDialog::Help,
            )) {
            ui_screens::settings_support::help_data(&mut data, &translate);
            "rating_prompt.rating_prompt_screen"
        } else {
            MODAL_POPUP
        };
        let mut paint_frame = PaintFrame {
            layouts: &mut self.text.layouts,
            font: &self.text.font,
            metrics,
            solid_page: self.images.solid_texture_page,
            safe_area: self.safe_area,
            content: [width, height],
            translate: &translate,
            language: runtime.text_generation(),
            now: self.time.clock.seconds(),
            nodes: &mut *nodes,
            next: &mut *next,
            renderers: &mut [],
        };
        let popup = renderer.render_screen(
            reference,
            &data,
            &context,
            state,
            engine::ScreenArt {
                images: Some(&self.menu.menu_artwork.refs),
                ..engine::ScreenArt::default()
            },
            &mut paint_frame,
        );
        let popup = match popup {
            Ok(Some(popup)) => popup,
            failed => {
                nodes.truncate(rollback.0);
                *next = rollback.1;
                self.screens
                    .paint_failures
                    .log_undrawn(reference, failed.err());
                self.menu.menu_scrolls.set_areas(Vec::new());
                return Some((Vec::new(), Vec::new()));
            }
        };
        let origin = [self.safe_area.left(), self.safe_area.top()];
        self.menu
            .menu_scrolls
            .set_areas(scroll_areas(&popup, origin));
        let mut hits = Vec::new();
        let mut keys = Vec::new();
        let mut sounds = Vec::new();
        for region in popup.hits.iter().filter(|region| region.enabled) {
            let action = match region.pressed.as_deref() {
                Some(
                    "popup_dialog.left_button"
                    | "popup_dialog.middle_button"
                    | "button.rating_yes_button",
                ) => confirm,
                Some(
                    "popup_dialog.rightcancel_button"
                    | "popup_dialog.escape"
                    | "button.menu_exit"
                    | "button.rating_no_button",
                ) => dismiss,
                _ => continue,
            };
            if let Some(bounds) = window_rect(region, popup.scale, origin) {
                hits.push((action, bounds));
                keys.push((action, region.key.clone()));
                sounds.extend(region.sound.clone().map(|sound| (action, sound)));
            }
        }
        self.screens.menu_sounds = MenuSounds::Declared(sounds);
        Some((hits, keys))
    }
}

/// The frame's scroll views in window-logical pixels, offsets in virtual px.
fn scroll_areas(frame: &EngineFrame, origin: [f32; 2]) -> Vec<ScrollArea> {
    let window = |r: [f64; 4]| {
        let to = |value: f64, axis: usize| value as f32 * frame.scale + origin[axis];
        rect(
            to(r[0], 0),
            to(r[1], 1),
            to(r[0] + r[2], 0),
            to(r[1] + r[3], 1),
        )
        .ok()
    };
    frame
        .hits
        .iter()
        .filter(|region| region.kind == json_ui::HitKind::ScrollView)
        .filter_map(|region| {
            let metrics = frame.report.scrolls.get(&region.key)?;
            Some(ScrollArea {
                key: region.key.clone(),
                viewport: metrics
                    .viewport_rect
                    .and_then(window)
                    .or_else(|| window_rect(region, frame.scale, origin))?,
                scale: frame.scale,
                offset: metrics.offset as f32,
                max: metrics.max_offset() as f32,
                speed: metrics.speed as f32,
                track: metrics.track.and_then(window),
                thumb: metrics.thumb.and_then(window),
                engine: Some((metrics.clone(), origin)),
                draggable: metrics.box_drag != json_ui::Draggable::NotDraggable,
            })
        })
        .collect()
}

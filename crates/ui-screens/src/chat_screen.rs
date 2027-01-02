//! The open chat through the built-in `chat.chat_screen`: history as the screen
//! controller's `messages_factory`, the edit box, command suggestions and usage
//! lines as the `auto_complete` collection, and the send and back buttons.
//! Editing, completion and sending stay with the client's runtime.

use launcher::menu::settings_options::SettingId;
use std::{
    collections::{BTreeMap, VecDeque},
    sync::Arc,
};

use json_ui::{
    CollectionItem, DataSource, FactoryItem, HitKind, HitRegion, Scalar, ScrollMetrics, ViewState,
};
use serde_json::Value;
use ui::{FONT_DESIGN_PIXEL_TEXELS, UiPoint, UiRect};
use ui_engine::cached_screen::CachedScreen;
use ui_engine::engine::{
    FormEngine, ScreenArt,
    screen::{PaintError, PaintFrame, ScreenRegistry},
};

use crate::chat_coordinates::ChatCoordinates;
use crate::regions::{segments, window_rect};
use crate::settings_chat::ChatSettings;
use crate::text::{bounded_visible_text, original_chat_line};

pub const CHAT_SCREEN: &str = "chat.chat_screen";

/// The open chat keeps the built-in presentation whatever server packs layer.
pub fn register(registry: &mut ScreenRegistry) {
    registry
        .catalog_mut()
        .extend(crate::settings_chat::keep_font_size_visible);
    registry.builtin_screen(CHAT_SCREEN);
}

/// The messages factory's `max_children_size`.
const MAX_MESSAGES: usize = 100;
/// The edit box caret's on and off time.
pub const CARET_BLINK_MILLIS: u64 = 500;
const MESSAGES_VIEW: &str = "messages_panel";
const MESSAGE_ROW_PREFIX: &str = "message_";

/// What a pointer press on the chat screen means.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ChatHit {
    TextInput,
    Suggestion(usize),
    Link(usize),
    ExtensionAction(usize),
    LinkOpen,
    LinkCancel,
    Send,
    SubmitCommand(usize),
    CopyCoordinates,
    Paste,
    CoordinateDropdown,
    CoordinateSource(bool),
    Close,
    SettingsOpen,
    SettingsClose,
    SettingsAction(launcher::menu::MenuAction),
}

#[derive(Clone, Copy, PartialEq)]
struct LinkGeneration {
    metrics: ui_engine::text_metrics::TextMetrics,
    scale: u32,
    origin: [u32; 2],
    font: assets::FontCatalogIdentity,
}

/// The chat screen's cached layout and last frame's input geometry.
#[derive(Default)]
pub struct ChatScreen {
    submissions: Vec<String>,
    links: Vec<String>,
    extension_events: Vec<String>,
    pending_link: Option<String>,
    link_hits: Vec<(ChatHit, UiRect, String)>,
    link_generation: Option<LinkGeneration>,
    link_annotations: Vec<ui::mod_presentation::ChatAction>,
    link_labels: Vec<json_ui::DrawNode>,
    rows: history::Rows,
    pub settings: ChatSettings,
    pub coordinates: ChatCoordinates,
    screen: CachedScreen,
    settled: bool,
    paint: ui_engine::engine::RetainedPaint,
    /// Window-logical hit rects and their layout keys, from the last frame.
    hits: Vec<(ChatHit, UiRect, String)>,
    /// Message controls can own hover feedback without a native chat action.
    hover_hits: Vec<(UiRect, String)>,
    edit_box: Option<String>,
    /// The messages view's key and extents from the last frame.
    scroll: Option<(String, ScrollMetrics)>,
    history_bounds: Option<UiRect>,
    /// Virtual px scrolled up from the newest message.
    from_bottom: f64,
    history_revision: (u64, usize),
    open: bool,
    /// Logical px per virtual px, from the last frame.
    scale: f32,
    pointer: Option<UiPoint>,
    /// The chat context, kept while the engine context, placement, input style and width stay.
    context: crate::hud_placement::PlacedContext<(crate::hud_placement::HudPlacement, bool, f64)>,
}

/// What one chat paint reads from the client's chat state.
pub struct ChatInput<'a> {
    /// The current local actor display name used for mention matching.
    pub local_player: &'a str,
    pub editor: &'a ui::ChatEditor,
    /// The history, oldest first.
    pub messages: &'a VecDeque<ui::ChatMessage>,
    /// The first retained row's monotonic identity, independent of network FIFO batches.
    pub first_message_id: u64,
    pub suggestions: &'a [Arc<str>],
    pub usage: Option<&'a str>,
    /// The keyboard-selected suggestion.
    pub selected_suggestion: Option<usize>,
    /// Chat text the personal HUD turns into extension actions.
    pub annotations: &'a [ui::mod_presentation::ChatAction],
    pub clocks: &'a BTreeMap<String, f64>,
    pub now_millis: u64,
}

impl ChatScreen {
    /// Paints the open chat, then its link confirmation over it, and records their input
    /// geometry.
    pub fn paint(
        &mut self,
        engine: &FormEngine,
        input: ChatInput<'_>,
        frame: &mut PaintFrame<'_>,
    ) -> Result<(), PaintError> {
        self.settled = false;
        if !self.open {
            self.from_bottom = 0.0;
        }
        self.open = true;
        let translate = frame.translate;
        let mut data = chat_data_with_history(
            &input,
            &self.settings,
            translate,
            &mut self.rows,
            frame.language,
        );
        crate::chat_coordinates::bind(self, &mut data, input.now_millis, &|key| {
            translate(key).map_or_else(|| key.to_owned(), |value| value.to_string())
        });
        crate::settings_chat::bind(&self.settings, &mut data, &|key| {
            translate(key).map_or_else(|| key.to_owned(), |value| value.to_string())
        });
        // The view's bag (`#scrolled_to_end`) as it stood last frame, for its view bindings.
        if let Some((key, metrics)) = &self.scroll
            && let Some(name) = key.rsplit('/').next()
        {
            data.set_control_values(name, metrics.feedback());
        }
        let view = self.view_state(input.selected_suggestion);
        let revision = (input.first_message_id, input.messages.len());
        let anchors = if revision != self.history_revision {
            history::anchors(
                self.screen.nodes(),
                self.scroll.as_ref(),
                self.from_bottom,
                &view,
            )
        } else {
            Vec::new()
        };
        self.history_revision = revision;
        let options = &self.settings.options;
        let context = self.context.get(
            engine.context(),
            (
                crate::hud_placement::HudPlacement::from_settings(options),
                options.bedrock_chat_input(),
                options.chat_message_max_width(),
            ),
            |base, (placement, bedrock, width)| {
                let base = crate::settings_chat::with_message_width(placement.placed(base), width);
                crate::chat_position::with_input(base, bedrock)
            },
        );
        let catalog = Arc::clone(engine.screen_catalog(CHAT_SCREEN));
        let metrics = frame.metrics;
        let px = metrics.scale.get() * FONT_DESIGN_PIXEL_TEXELS as f32;
        let language = frame.language;
        let color = crate::settings_chat::default_color(&self.settings.options);
        let text_format = |node: &json_ui::DrawNode, text: &str| {
            crate::settings_chat::message_text(
                &node.key,
                MESSAGES_VIEW,
                text,
                color,
                Some(self.settings.options.mentions_color_code()),
                self.settings
                    .options
                    .mentions_only_self()
                    .then_some(input.local_player),
            )
        };
        let art = ScreenArt {
            text_format: Some(&text_format),
            pointer: self.pointer.map(|point| {
                [
                    (point.x() - frame.safe_area.left()) / px,
                    (point.y() - frame.safe_area.top()) / px,
                ]
            }),
            clocks: Some(input.clocks),
            view: Some(&view),
            edit: Some(ui_engine::engine::host_edit::Feedback::from_chat(
                input.editor,
                (input.now_millis / CARET_BLINK_MILLIS).is_multiple_of(2),
            )),
            ..ScreenArt::default()
        };
        let screen = &mut self.screen;
        let data = Arc::new(data);
        let drawn = engine.draw_retained(&mut self.paint, false, art, frame, |env, root| {
            history::render(
                screen,
                CHAT_SCREEN,
                &catalog,
                &context,
                data,
                (root, px, language),
                env,
                &view,
                &anchors,
            )
        })?;
        self.hits.clear();
        self.submissions.clear();
        self.hover_hits.clear();
        self.edit_box = None;
        let Some(drawn) = drawn else {
            return Ok(());
        };
        self.scale = drawn.scale;
        let previous_scroll = self.scroll.take();
        self.scroll = drawn
            .report
            .scrolls
            .iter()
            .find(|(key, _)| key.contains(MESSAGES_VIEW))
            .map(|(key, metrics)| (key.clone(), metrics.clone()));
        if let Some((_, metrics)) = &self.scroll {
            self.from_bottom = (metrics.max_offset() - metrics.offset).max(0.0);
        }
        self.history_bounds = self.scroll.as_ref().and_then(|(_, metrics)| {
            let [x, y, w, h] = metrics.viewport_rect?;
            ui::UiRect::new(
                ui::UiPoint::new(
                    drawn.origin[0] + x as f32 * drawn.scale,
                    drawn.origin[1] + y as f32 * drawn.scale,
                )
                .ok()?,
                ui::UiPoint::new(
                    drawn.origin[0] + (x + w) as f32 * drawn.scale,
                    drawn.origin[1] + (y + h) as f32 * drawn.scale,
                )
                .ok()?,
            )
            .ok()
        });
        if !self.settings.open && self.pending_link.is_none() {
            let generation = LinkGeneration {
                metrics,
                scale: drawn.scale.to_bits(),
                origin: drawn.origin.map(f32::to_bits),
                font: frame.font.identity(),
            };
            let labels = crate::chat_links::labels(self.screen.nodes(), &view);
            if self.link_generation != Some(generation)
                || self.link_annotations != input.annotations
                || !labels.clone().eq(&self.link_labels)
            {
                self.link_labels.clear();
                self.link_labels.extend(labels.cloned());
                self.link_annotations.clear();
                self.link_annotations.extend_from_slice(input.annotations);
                self.links.clear();
                self.link_hits.clear();
                for (url, bounds, key) in crate::chat_links::hits(
                    &self.link_labels,
                    &view,
                    metrics,
                    frame.font,
                    frame.layouts,
                    drawn.scale,
                    drawn.origin,
                    input.annotations,
                ) {
                    let index = self.links.len();
                    self.links.push(url);
                    let hit = if self.links[index].starts_with("extension-action:") {
                        ChatHit::ExtensionAction(index)
                    } else {
                        ChatHit::Link(index)
                    };
                    self.link_hits.push((hit, bounds, key));
                }
                self.link_generation = Some(generation);
            }
            self.hits.extend(self.link_hits.iter().cloned());
        }
        for region in drawn.hits.iter().filter(|region| region.enabled) {
            if !self.settings.open
                && self.pending_link.is_none()
                && region.input.hover_enabled
                && (region.kind != HitKind::Panel || region.input.consume_hover_events)
                && let Some(bounds) = window_rect(region, drawn.scale, drawn.origin)
            {
                self.hover_hits.push((bounds, region.key.clone()));
            }
            if region.kind == HitKind::EditBox {
                if !self.settings.open && !region.key.contains(MESSAGES_VIEW) {
                    self.edit_box = Some(region.key.clone());
                    if let Some(bounds) = window_rect(region, drawn.scale, drawn.origin) {
                        self.hits
                            .push((ChatHit::TextInput, bounds, region.key.clone()));
                    }
                }
                continue;
            }
            if let Some(actions) =
                crate::settings_controls::slider_actions(&self.settings.options, region)
            {
                for (step, bounds) in segments(region, actions.len(), drawn.scale, drawn.origin) {
                    self.hits.push((
                        ChatHit::SettingsAction(actions[step]),
                        bounds,
                        region.key.clone(),
                    ));
                }
                continue;
            }
            let hit = crate::settings_chat::action(&self.settings, region)
                .map(ChatHit::SettingsAction)
                .or_else(|| crate::chat_coordinates::action(region))
                .or_else(|| chat_hit(region));
            let Some(mut hit) = hit else {
                continue;
            };
            if hit == ChatHit::Send {
                match crate::chat_submission::linked_command(
                    region,
                    &drawn.hits,
                    region.key.contains(MESSAGES_VIEW),
                ) {
                    crate::chat_submission::Submission::Draft => {}
                    crate::chat_submission::Submission::Ignore => continue,
                    crate::chat_submission::Submission::Command(command) => {
                        hit = ChatHit::SubmitCommand(self.submissions.len());
                        self.submissions.push(command.to_owned());
                    }
                }
            }
            if self.settings.open
                && !matches!(hit, ChatHit::SettingsClose | ChatHit::SettingsAction(_))
            {
                continue;
            }
            if let Some(bounds) = window_rect(region, drawn.scale, drawn.origin) {
                self.hits.push((hit, bounds, region.key.clone()));
            }
        }
        self.settled = self.pending_link.is_none()
            && !self.settings.open
            && !self.screen.needs_feedback()
            && self.scroll == previous_scroll
            && view.same_drawing(&self.view_state(input.selected_suggestion));
        self.paint_link_dialog(engine, frame)
    }

    /// Only the main chat paint participates in frame reuse.
    pub fn retained_paint(&self) -> Option<&ui_engine::engine::RetainedPaint> {
        self.settled.then_some(&self.paint)
    }

    /// Draws the confirmation for the retained link, whose buttons alone then take input.
    fn paint_link_dialog(
        &mut self,
        engine: &FormEngine,
        frame: &mut PaintFrame<'_>,
    ) -> Result<(), PaintError> {
        let Some(url) = self.pending_link.as_ref() else {
            return Ok(());
        };
        self.submissions.clear();
        self.hits.clear();
        self.hover_hits.clear();
        let model = json_ui::FormModel::Modal(json_ui::ModalForm {
            title: "Open link?".to_owned(),
            button1: "Open".to_owned(),
            button2: "Cancel".to_owned(),
            ..Default::default()
        });
        let context = json_ui::form_context(&model, &crate::menu_screens::retail_context());
        let mut data = json_ui::form_data_source(&model, &context);
        data.set_control_value(
            json_ui::vanilla::Control::ModalBgButtons.as_str(),
            json_ui::vanilla::Binding::ModalLabelText.as_str(),
            Scalar::LiteralText(url.clone()),
        );
        let state = json_ui::ViewState::default();
        let drawn = engine.render_screen(
            json_ui::form_template(&model),
            &data,
            &context,
            &state,
            ScreenArt::default(),
            frame,
        )?;
        if let Some(drawn) = drawn {
            for region in drawn.hits.iter().filter(|region| region.enabled) {
                let hit = match region.pressed.as_deref() {
                    Some("popup_dialog.left_button") => ChatHit::LinkOpen,
                    Some(
                        "popup_dialog.rightcancel_button"
                        | "popup_dialog.escape"
                        | "button.menu_cancel"
                        | "button.menu_exit",
                    ) => ChatHit::LinkCancel,
                    _ => continue,
                };
                if let Some(rect) = window_rect(region, drawn.scale, drawn.origin) {
                    self.hits.push((hit, rect, region.key.clone()));
                }
            }
        }
        Ok(())
    }

    /// Returns a displayed web target from the last chat frame.
    pub fn link(&self, index: usize) -> Option<&str> {
        self.links.get(index).map(String::as_str)
    }

    /// Returns only command text attached to a live Send hit in the last frame.
    pub fn submission(&self, index: usize) -> Option<&str> {
        self.submissions.get(index).map(String::as_str)
    }

    /// Forget the open chat's scroll and hover once the screen closes.
    pub fn close(&mut self) {
        self.open = false;
        self.paint.forget();
        // History rows are keyed by message, style and language across opens. Discard
        // only the edit-dependent completions when the input loses focus.
        self.rows.completions = Completions::default();
        self.history_bounds = None;
        self.settings.open = false;
        self.hits.clear();
        self.hover_hits.clear();
        self.links.clear();
        self.submissions.clear();
        self.pending_link = None;
        self.link_hits.clear();
        self.link_generation = None;
        self.link_annotations.clear();
        self.link_labels.clear();
        self.pointer = None;
    }

    /// Whether the last frame drew the open chat.
    pub fn drawn(&self) -> bool {
        self.open
    }

    /// What a press at the window-logical `position` hits on the open chat.
    pub fn hit_test(&self, position: UiPoint) -> Option<ChatHit> {
        self.hits
            .iter()
            .rev()
            .find_map(|(hit, bounds, _)| bounds.contains(position).then_some(*hit))
    }

    /// Track the pointer for next frame's hover state.
    /// Whether the pointer changed.
    pub fn set_pointer(&mut self, position: Option<UiPoint>) -> bool {
        std::mem::replace(&mut self.pointer, position) != position
    }

    /// Identifies a settings slider from its current painted value segments.
    pub fn slider_at(&self, point: UiPoint) -> Option<u16> {
        use launcher::menu::{
            MenuAction,
            settings_options::{SETTINGS_OPTIONS, SettingKind},
        };
        if !self.settings.open || self.pending_link.is_some() {
            return None;
        }
        let ChatHit::SettingsAction(MenuAction::SettingsOption(index, _)) = self.hit_test(point)?
        else {
            return None;
        };
        SETTINGS_OPTIONS
            .get(usize::from(index))
            .is_some_and(|option| matches!(option.kind, SettingKind::Slider))
            .then_some(index)
    }

    /// Maps a captured slider finger horizontally, including beyond its painted endpoints.
    pub fn slider_action(&self, index: u16, point: UiPoint) -> Option<launcher::menu::MenuAction> {
        use launcher::menu::MenuAction;
        if !self.settings.open || self.pending_link.is_some() {
            return None;
        }
        let segments = || {
            self.hits.iter().filter_map(|(hit, bounds, _)| match hit {
                ChatHit::SettingsAction(action @ MenuAction::SettingsOption(at, _))
                    if *at == index =>
                {
                    Some((*action, *bounds))
                }
                _ => None,
            })
        };
        let left = segments()
            .map(|(_, bounds)| bounds.min().x())
            .reduce(f32::min)?;
        let right = segments()
            .map(|(_, bounds)| bounds.max().x())
            .reduce(f32::max)?;
        let x = point.x().clamp(left, right);
        segments().rev().find_map(|(action, bounds)| {
            (x >= bounds.min().x() && x <= bounds.max().x()).then_some(action)
        })
    }

    /// Whether a finger may start scrolling history, excluding modal chat controls.
    pub fn history_contains(&self, point: UiPoint) -> bool {
        !self.settings.open
            && self.pending_link.is_none()
            && self
                .history_bounds
                .is_some_and(|bounds| bounds.contains(point))
    }

    /// Scroll the history by a wheel delta in notches, or logical px when
    /// `pixels`; positive scrolls toward older messages.
    pub fn scroll(&mut self, delta: f32, pixels: bool) {
        if self.settings.open || self.pending_link.is_some() {
            return;
        }
        let Some(metrics) = self.scroll.as_ref().map(|(_, metrics)| metrics.clone()) else {
            return;
        };
        let max = metrics.max_offset();
        self.from_bottom = if pixels {
            (self.from_bottom + f64::from(delta / self.scale.max(f32::EPSILON))).clamp(0.0, max)
        } else {
            let at = ScrollMetrics {
                offset: (max - self.from_bottom).clamp(0.0, max),
                ..metrics
            };
            max - at.offset_for_wheel(f64::from(delta))
        };
    }

    /// Retains the clicked target while the native popup owns chat input.
    pub fn request_link(&mut self, index: usize) {
        if self.pending_link.is_none() && !self.settings.open {
            self.pending_link = self.links.get(index).cloned();
            self.hits.clear();
        }
    }

    pub fn link_confirmation_open(&self) -> bool {
        self.pending_link.is_some()
    }

    pub fn cancel_link(&mut self) {
        self.pending_link = None;
        self.hits.clear();
    }

    /// Call only after the popup's explicit Open action.
    pub fn take_confirmed_link(&mut self) -> Option<String> {
        self.hits.clear();
        self.pending_link.take()
    }

    /// Records a native chat click as a bounded extension control event.
    pub fn request_extension_action(&mut self, index: usize) {
        if self.extension_events.len() >= ui::mod_panel::MAX_PANEL_EVENTS {
            return;
        }
        if let Some(action) = self
            .links
            .get(index)
            .and_then(|link| link.strip_prefix("extension-action:"))
        {
            self.extension_events.push(action.to_owned());
        }
    }

    /// Consumes native chat actions once; the caller routes them to their cosmetic owner.
    pub fn take_extension_actions(&mut self) -> Vec<String> {
        std::mem::take(&mut self.extension_events)
    }

    /// Drops link hits and pending extension events whose chat actions were withdrawn.
    pub fn forget_annotations(&mut self) {
        self.link_generation = None;
        self.link_annotations.clear();
        self.link_labels.clear();
        self.link_hits.clear();
        self.extension_events.clear();
    }

    /// The open chat's last laid-out draw nodes, in virtual px.
    pub fn nodes(&self) -> &[json_ui::DrawNode] {
        self.screen.shown_nodes()
    }

    /// The open chat's hit rects from the last frame.
    pub fn hits(&self) -> Vec<(ChatHit, UiRect)> {
        self.hits
            .iter()
            .map(|(hit, bounds, _)| (*hit, *bounds))
            .collect()
    }

    fn view_state(&self, selected: Option<usize>) -> ViewState {
        let selected = selected.and_then(|selected| {
            self.hits
                .iter()
                .find(|(hit, ..)| *hit == ChatHit::Suggestion(selected))
                .map(|(_, _, key)| key.clone())
        });
        let hovered = (!self.settings.open && self.pending_link.is_none())
            .then(|| {
                self.pointer.and_then(|point| {
                    self.hover_hits
                        .iter()
                        .rev()
                        .find(|(bounds, _)| bounds.contains(point))
                        .map(|(_, key)| key.clone())
                })
            })
            .flatten()
            .or_else(|| {
                self.pointer.and_then(|point| {
                    self.hits
                        .iter()
                        .rev()
                        .find(|(_, bounds, _)| bounds.contains(point))
                        .map(|(_, _, key)| key.clone())
                })
            })
            .or_else(|| selected.clone());
        let mut view = ViewState {
            hovered,
            focused: self.edit_box.clone(),
            ..ViewState::default()
        };
        // Keyboard completion keeps its hover look while the pointer follows message controls.
        view.focus_memory.held = selected;
        // Follow updates only at the bottom. While reading history, the controller
        // owns the offset and restores a surviving message after layout.
        if let Some((key, metrics)) = &self.scroll {
            let max = metrics.max_offset();
            view.scroll
                .insert(key.clone(), (max - self.from_bottom).max(0.0));
            view.scroll_state.insert(
                key.clone(),
                json_ui::ScrollRetained {
                    extent: (self.from_bottom == 0.0).then_some(max),
                    ..Default::default()
                },
            );
        }
        view
    }
}

#[cfg(test)]
fn chat_data(
    input: &ChatInput<'_>,
    settings: &ChatSettings,
    translate: &dyn Fn(&str) -> Option<Arc<str>>,
) -> DataSource {
    chat_data_with_history(
        input,
        settings,
        translate,
        &mut history::Rows::default(),
        [0; 3],
    )
}

/// The edit box and suggestions change independently of the message history.
fn chat_data_with_history(
    input: &ChatInput<'_>,
    settings: &ChatSettings,
    translate: &dyn Fn(&str) -> Option<Arc<str>>,
    rows: &mut history::Rows,
    language: [usize; 3],
) -> DataSource {
    let settings = &*settings.options;
    let mut data = DataSource::new();
    data.set_strict(true);
    data.set_global(
        json_ui::vanilla::Binding::ChatVisible.as_str(),
        Scalar::Bool(settings.value(SettingId::HideChat) == 0),
    );
    data.set_global(
        "#chat_background_opacity",
        Scalar::Num(crate::settings_chat::background_opacity(settings)),
    );
    let text = |key: &str, fallback: &str| {
        Scalar::Text(translate(key).map_or_else(|| fallback.to_owned(), |text| text.to_string()))
    };
    let editor = input.editor;
    data.set_global(
        "#message_text_box_content",
        Scalar::Text(editor.as_str().to_owned()),
    );
    let before = &editor.as_str()[..editor.cursor_byte()];
    let completion_start = protocol::ChatAutocompleteCatalog::replacement_start(before)
        .max(usize::from(before.starts_with('/')));
    data.set_global(
        "#cinnabar_chat_completion_prefix",
        Scalar::Text(before[..completion_start].to_owned()),
    );
    for flag in ["#send_button_visible", "#chat_title_visible"] {
        data.set_global(flag, Scalar::Bool(true));
    }
    data.set_global("#chat_title_text", text("chat.title", "Chat"));
    data.set_global(
        "#back_button_text",
        text("controller.buttonTip.back", "Back"),
    );
    data.set_global(
        "#send_button_accessibility_text",
        text("accessibility.chat.tts.send", ""),
    );
    rows.bind(
        &mut data,
        input,
        settings.value(SettingId::HideChat) != 0,
        (
            crate::settings_chat::chat_text(settings),
            crate::settings_chat::background_opacity(settings),
            language,
        ),
        translate,
    );
    let completions = &mut rows.completions;
    completions.refresh(before, input.suggestions, input.usage, language, translate);
    data.set_global("#chat_visible", Scalar::Bool(completions.items.is_empty()));
    data.set_shared_collection("auto_complete", Arc::clone(&completions.items));
    data
}

#[derive(Default)]
struct Completions {
    prefix: String,
    suggestions: Vec<Arc<str>>,
    usage: Option<String>,
    language: [usize; 3],
    items: Arc<[CollectionItem]>,
}

impl Completions {
    /// Selection and caret visibility affect the view, not the rows.
    fn refresh(
        &mut self,
        before: &str,
        suggestions: &[Arc<str>],
        usage: Option<&str>,
        language: [usize; 3],
        translate: &dyn Fn(&str) -> Option<Arc<str>>,
    ) {
        if self.prefix == before
            && self.suggestions == suggestions
            && self.usage.as_deref() == usage
            && self.language == language
        {
            return;
        }
        self.prefix.clear();
        self.prefix.push_str(before);
        self.suggestions.clear();
        self.suggestions.extend_from_slice(suggestions);
        self.usage = usage.map(str::to_owned);
        self.language = language;
        let row = |text: &str, suggestion: bool| {
            CollectionItem::default()
                .with(
                    "#auto_complete_text",
                    Scalar::Text(bounded_visible_text(text).to_owned()),
                )
                .with("#is_autocomplete_suggestion", Scalar::Bool(suggestion))
        };
        // Suggestions list upward from the edit box; the usage line sits nearest it.
        self.items = suggestions
            .iter()
            .map(|suggestion| row(&suggestion_row_text(before, suggestion, translate), true))
            .chain(usage.map(|usage| row(usage, false)))
            .collect();
    }
}

/// Colors the typed match and adds a translated built-in suggestion description.
fn suggestion_row_text(
    before: &str,
    suggestion: &str,
    translate: &dyn Fn(&str) -> Option<Arc<str>>,
) -> String {
    use protocol::ChatAutocompleteCatalog;

    let text = bounded_visible_text(ChatAutocompleteCatalog::suggestion_text(before, suggestion));
    let matched = ChatAutocompleteCatalog::suggestion_match(before, suggestion)
        .filter(|range| text.get(range.clone()).is_some());
    let mut row = if let Some(range) = matched {
        format!(
            "§7{}§f{}§7{}",
            &text[..range.start],
            &text[range.clone()],
            &text[range.end..]
        )
    } else {
        format!("§7{text}")
    };
    if let Some(key) = ChatAutocompleteCatalog::suggestion_description(before, suggestion)
        && let Some(description) = translate(&key)
    {
        row.push_str("§7 - §f");
        row.push_str(bounded_visible_text(&description));
    }
    row.push_str("§r");
    row
}

fn chat_hit(region: &HitRegion) -> Option<ChatHit> {
    match region.pressed.as_deref()? {
        "button.open_chat_settings" => Some(ChatHit::SettingsOpen),
        "button.close_chat_settings" => Some(ChatHit::SettingsClose),
        "button.click_autocomplete" => region.collection_index.map(ChatHit::Suggestion),
        "button.send" => Some(ChatHit::Send),
        "button.menu_exit" | "button.menu_cancel" | "button.chat_menu_cancel" => {
            Some(ChatHit::Close)
        }
        _ => None,
    }
}

#[cfg(test)]
mod geometry_tests;
mod history;
#[cfg(test)]
mod history_tests;
#[cfg(test)]
mod hover_tests;
#[cfg(test)]
mod tests;

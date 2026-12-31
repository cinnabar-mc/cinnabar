//! Retains bounded HUD components before allocating their text and collection models.

use std::sync::Arc;

use json_ui::{Catalog, HudChanges, HudGamepad, HudModel, HudSlot, HudText, HudTitle, Timed};
use launcher::menu::settings_options::{BindingId, SettingId, SettingsOptions, control_emoticon};
use semantic_input::PhysicalControl;
use ui::{BossBarView, IconRef, MAX_SHOWN_BOSS_BARS, TimedText};
use ui_screens::text::bounded_text;

use super::super::super::{HudFrame, bounded_visible_text, resolve_chat_line};
use super::{ITEM_NAME_MILLIS, MAX_CHAT_LINES, popups_allowed};
use crate::ui_runtime::{Translator, UiRuntime, presentation::frame_clock::FrameClock};

mod components;
use components::{boss_model, sidebar_model, world_text_input, world_text_lines};

/// Resolves the active controller layout, including remaps and physical button swaps.
pub(super) fn gamepad_buttons(
    runtime: &UiRuntime,
    settings: &SettingsOptions,
) -> Option<HudGamepad> {
    if runtime.input_mode() != semantic_input::InputMode::GamePad {
        return None;
    }
    let icon = |binding: BindingId| {
        let control = settings.key_control(binding.row(true)?)?;
        Some(match control {
            PhysicalControl::GamepadButton(6) => "xbox_select_button",
            PhysicalControl::GamepadButton(7) => "xbox_start_button",
            // The two trigger textures use a different word order from their text glyphs.
            _ => match control_emoticon(control)? {
                "xbox_trigger_left" => "xbox_left_trigger",
                "xbox_trigger_right" => "xbox_right_trigger",
                name => name,
            },
        })
    };
    Some(HudGamepad {
        emote: icon(BindingId::Emote),
        drop_item: icon(BindingId::Drop),
        inventory: icon(BindingId::Inventory),
    })
}

/// Creative hides durability on the HUD but keeps it in containers. Only chemistry sticks
/// opt in to the HUD bar, and they have no durability maximum here.
fn hud_durability(player: &player_state::PlayerState, durability: Option<f32>) -> Option<f32> {
    durability
        .filter(|_| player.facts.player_game_mode() != Some(protocol::PlayerGameMode::Creative))
}

/// A refresh precedes a fallible paint. Only the first layout gets the timer fallback.
#[derive(Default, Clone, Copy, PartialEq, Eq)]
pub(super) enum LayoutState {
    #[default]
    Initial,
    Painted,
    Invalidated,
}

/// The current HUD model and the exact icon table its item references index.
#[derive(Default)]
pub(in crate::ui_runtime::presentation) struct SemanticHud {
    pub(super) model: HudModel,
    pub(super) shown: super::shown::Cache,
    /// The server texts readers follow across layouts, in [`HudText`] order.
    pub(super) texts: [super::shown::Channel; 6],
    pub(in crate::ui_runtime::presentation) icons: Vec<IconRef>,
    session: Option<u64>,
    pub(super) layout: LayoutState,
    catalog: Option<Arc<Catalog>>,
    language: [usize; 3],
    // Keep the language tables alive so their addresses cannot be reused under this key.
    _translator: Translator,
    chat_rows: Vec<u64>,
    #[cfg(test)]
    chat_resolutions: usize,
    chat_options: Option<(f64, char, char, bool)>,
    sidebar_key: Option<(u64, u64, bool)>,
    pub(super) bosses: Vec<BossBarView>,
    world_text: components::WorldTextInput,
    /// Whether vanilla shows the position line this frame, ignoring a mod hiding it.
    position_shown: bool,
    #[cfg(test)]
    pub(in crate::ui_runtime::presentation) constructions: [usize; json_ui::HudChanges::COUNT],
}

impl SemanticHud {
    /// A session can supply a new model before its first layout succeeds.
    pub(super) fn layout_for(&self, runtime: &UiRuntime) -> LayoutState {
        if self.session == Some(runtime.session_id()) {
            self.layout
        } else {
            LayoutState::Initial
        }
    }

    /// Whether vanilla showed the position line at the last refresh, ignoring a mod hiding it.
    pub(super) fn position_shown(&self) -> bool {
        self.position_shown
    }

    /// Updates only changed semantic components; paint and preview state stay with the caller.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn refresh(
        &mut self,
        player: &player_state::PlayerState,
        runtime: &UiRuntime,
        frame: &HudFrame,
        clock: &FrameClock,
        sidebar: Option<&super::super::super::retained_hud::PresentedScoreboard>,
        sidebar_key: (u64, u64, bool),
        settings: &SettingsOptions,
        hide_effects: bool,
        hide_position: bool,
        catalog: &Arc<Catalog>,
    ) -> HudChanges {
        let previous = self.layout_for(runtime);
        self.layout = match previous {
            LayoutState::Initial => LayoutState::Initial,
            LayoutState::Painted | LayoutState::Invalidated => LayoutState::Invalidated,
        };
        // Repeat all bindings on retry, even if the model itself is unchanged.
        let reset = previous != LayoutState::Painted
            || self
                .catalog
                .as_ref()
                .is_none_or(|old| !Arc::ptr_eq(old, catalog));
        let language = runtime.text_generation();
        let language_changed = self.language != language;
        if self.session != Some(runtime.session_id()) {
            self.texts = Default::default();
        }
        if reset {
            self.session = Some(runtime.session_id());
            self.catalog = Some(Arc::clone(catalog));
        }
        if reset || language_changed {
            self.language = language;
            self._translator = runtime.translator();
        }
        let old_hotbar_visible = self.model.hotbar_visible;
        let old_survival = self.model.survival_ui;
        let mut changes = HudChanges {
            status: self.refresh_status(player, runtime, frame, clock, settings, hide_effects)
                || reset,
            ..Default::default()
        };
        if reset || !self.hotbar_matches(player, runtime, frame) {
            self.refresh_hotbar(player, runtime, frame);
            changes.hotbar = true;
        }
        changes.hotbar |= old_hotbar_visible != self.model.hotbar_visible;
        changes.hotbar |= replace(&mut self.model.gamepad, gamepad_buttons(runtime, settings));
        changes.text = self.refresh_text(player, runtime, frame, clock) || reset;
        // Item-name controls bind survival padding at creation.
        changes.text |= old_survival != self.model.survival_ui;
        changes.chat = self.refresh_chat(runtime, clock, settings, reset || language_changed);
        if reset || self.sidebar_key != Some(sidebar_key) {
            self.model.sidebar = sidebar.map(sidebar_model);
            self.sidebar_key = Some(sidebar_key);
            changes.sidebar = true;
        }
        if reset
            || !runtime
                .boss_bars()
                .stacked_iter()
                .take(MAX_SHOWN_BOSS_BARS)
                .eq(self.bosses.iter().cloned())
        {
            self.bosses = runtime
                .boss_bars()
                .stacked_iter()
                .take(MAX_SHOWN_BOSS_BARS)
                .collect();
            self.model.boss_bars = self.bosses.iter().map(boss_model).collect();
            changes.boss_bars = true;
        }
        let world_text = world_text_input(runtime, frame);
        self.position_shown = world_text.shows_position();
        let world_text = if hide_position {
            world_text.without_position()
        } else {
            world_text
        };
        if reset || language_changed || world_text != self.world_text {
            (self.model.player_position, self.model.days_played) =
                world_text_lines(runtime, world_text);
            self.world_text = world_text;
            changes.world_text = true;
        }
        let background_changed = replace(
            &mut self.model.text_background_alpha,
            f64::from(settings.value(SettingId::HudTextBackgroundOpacity)) / 100.0,
        );
        changes.world_text |= background_changed;
        changes.text |= background_changed;
        #[cfg(test)]
        for (count, changed) in self.constructions.iter_mut().zip(changes.components()) {
            *count += usize::from(changed);
        }
        changes
    }

    /// Refreshes cheap visibility and numeric bindings without allocating a model key.
    fn refresh_status(
        &mut self,
        player: &player_state::PlayerState,
        runtime: &UiRuntime,
        frame: &HudFrame,
        clock: &FrameClock,
        settings: &SettingsOptions,
        hide_effects: bool,
    ) -> bool {
        let model = &mut self.model;
        let survival = player.facts.survival_stats_visible();
        let hotbar = player
            .facts
            .player_game_mode()
            .is_none_or(|mode| mode.shows_hotbar());
        let experience = runtime.hud().experience();
        let riding = survival && frame.mount_health.is_some();
        let bubbles = survival
            && runtime
                .hud()
                .air()
                .is_some_and(|air| air.current() < air.maximum());
        let mut changed = replace(&mut model.survival_ui, survival);
        changed |= replace(
            &mut model.hide_centered,
            runtime.server_forms().active().is_some(),
        );
        let locator = hotbar
            && frame.mount_jump.is_none()
            && frame.locator_view.is_some()
            && runtime.session.locator.visible_at(frame.dimension, clock);
        changed |= replace(&mut model.locator_bar, locator);
        changed |= replace(
            &mut model.armor_visible,
            runtime
                .hud()
                .armor()
                .is_some_and(|armor| armor.current() > 0),
        );
        changed |= replace(
            &mut model.hotbar_visible,
            hotbar && !model.hide_centered && player.selected_hotbar_slot().is_some(),
        );
        changed |= replace(
            &mut model.xp_bar,
            survival && experience.is_some() && frame.mount_jump.is_none() && !locator,
        );
        changed |= replace(
            &mut model.exp_progress,
            experience.map_or(0.0, |xp| f64::from(xp.progress)),
        );
        changed |= replace(&mut model.level, experience.map_or(0, |xp| xp.level));
        changed |= replace(&mut model.riding_hearts, riding);
        changed |= replace(&mut model.bubbles_visible, bubbles);
        changed |= replace(
            &mut model.paper_doll,
            frame.paper_doll_requested(player.facts.player_game_mode(), settings),
        );
        let effects_tick = runtime.effects_tick_at(clock);
        changed |= replace(
            &mut model.effects_visible,
            !hide_effects
                && runtime
                    .gameplay_hud()
                    .effects()
                    .iter()
                    .any(|effect| effect.visible_at_tick(effects_tick)),
        );
        changed |= replace(&mut model.spectator, !hotbar);
        changed
    }

    /// Compares the already captured inventory projection by the values the HUD displays.
    fn hotbar_matches(
        &self,
        player: &player_state::PlayerState,
        runtime: &UiRuntime,
        frame: &HudFrame,
    ) -> bool {
        let facts = player.inventory.ledger().item_facts();
        self.model.hotbar.len() == frame.hotbar_stacks.len()
            && self.model.hotbar.iter().enumerate().all(|(index, slot)| {
                self.slot_matches(
                    facts,
                    slot,
                    frame.hotbar_stacks[index].as_ref(),
                    frame.hotbar_icons[index],
                    hud_durability(player, frame.hotbar_durability[index]),
                    player.selected_hotbar_slot() == Some(index as u8),
                )
            })
            && match (&self.model.offhand, runtime.local_offhand_stack(player)) {
                (None, None) => true,
                (Some(slot), Some(stack)) => self.slot_matches(
                    facts,
                    slot,
                    Some(stack),
                    frame.offhand_icon,
                    hud_durability(player, frame.offhand_durability),
                    false,
                ),
                _ => false,
            }
    }

    /// Checks an item cell against its retained icon index and displayed stack values.
    fn slot_matches(
        &self,
        facts: &inventory::SessionItemFacts,
        slot: &HudSlot,
        stack: Option<&protocol::NetworkItemStack>,
        icon: Option<IconRef>,
        durability: Option<f32>,
        selected: bool,
    ) -> bool {
        slot.count == stack.map_or(0, |stack| u32::from(stack.count))
            && slot.id_aux == stack.map(|stack| facts.id_aux(stack))
            && slot.selected == selected
            && slot.durability == stack.and(durability).map(f64::from)
            && slot.icon.and_then(|index| self.icons.get(index).copied()) == stack.and(icon)
    }

    /// Rebuilds hotbar cells and their shared dense icon table together, preserving all references.
    fn refresh_hotbar(
        &mut self,
        player: &player_state::PlayerState,
        runtime: &UiRuntime,
        frame: &HudFrame,
    ) {
        self.icons.clear();
        let facts = player.inventory.ledger().item_facts();
        let mut slot = |stack: Option<&protocol::NetworkItemStack>,
                        icon: Option<IconRef>,
                        durability: Option<f32>,
                        selected: bool| {
            let icon = stack.and(icon).map(|icon| {
                self.icons.push(icon);
                self.icons.len() - 1
            });
            HudSlot {
                icon,
                id_aux: stack.map(|stack| facts.id_aux(stack)),
                count: stack.map_or(0, |stack| u32::from(stack.count)),
                selected,
                durability: stack.and(hud_durability(player, durability)).map(f64::from),
            }
        };
        self.model.hotbar = (0..frame.hotbar_stacks.len())
            .map(|index| {
                slot(
                    frame.hotbar_stacks[index].as_ref(),
                    frame.hotbar_icons[index],
                    frame.hotbar_durability[index],
                    player.selected_hotbar_slot() == Some(index as u8),
                )
            })
            .collect();
        self.model.offhand = runtime.local_offhand_stack(player).map(|stack| {
            slot(
                Some(stack),
                frame.offhand_icon,
                frame.offhand_durability,
                false,
            )
        });
    }

    /// Keeps text and creation clocks until a request or a visibility boundary changes them.
    fn refresh_text(
        &mut self,
        player: &player_state::PlayerState,
        runtime: &UiRuntime,
        frame: &HudFrame,
        clock: &FrameClock,
    ) -> bool {
        for (channel, (_, latest)) in self.texts.iter_mut().zip(latest_texts(player, runtime)) {
            channel.lay_out(latest.map(|(text, _)| text).filter(|text| !text.is_empty()));
        }
        let visible = |text: &&TimedText| clock.before(text.expires_millis);
        let [popup, jukebox] = popups(player, runtime);
        let title = runtime.hud().title().filter(visible);
        let subtitle = runtime.hud().subtitle().filter(visible);
        let mut changed = refresh_title(&mut self.model.title, title, subtitle);
        changed |= refresh_controller_text(&mut self.model.title_text, runtime.hud().title_text());
        changed |=
            refresh_controller_text(&mut self.model.subtitle_text, runtime.hud().subtitle_text());
        let actionbar = runtime.hud().actionbar_request();
        changed |= replace(
            &mut self.model.actionbar_creation_id,
            actionbar.map(|text| text.fifo_sequence),
        );
        changed |= refresh_timed(
            &mut self.model.actionbar,
            actionbar.map(|text| (text.text.as_ref(), text.started_millis)),
        );
        changed |= refresh_timed(
            &mut self.model.tip,
            runtime
                .hud()
                .tip_request()
                .map(|text| (text.text.as_ref(), text.started_millis)),
        );
        changed |= refresh_timed(
            &mut self.model.jukebox_popup,
            jukebox
                .filter(visible)
                .map(|text| (text.text.as_ref(), text.started_millis)),
        );
        let item_name = runtime
            .selected_item_changed_millis()
            .filter(|changed| clock.before(changed.saturating_add(ITEM_NAME_MILLIS)))
            .zip(frame.selected_item_name.as_deref())
            .filter(|_| self.model.hotbar_visible && player.selected_hotbar_slot().is_some())
            .map(|(changed, name)| (bounded_visible_text(name), changed));
        let popup = popup
            .filter(visible)
            .map(|text| (text.text.as_ref(), text.started_millis));
        changed |= refresh_timed(&mut self.model.popup, popup);
        changed |= refresh_timed(
            &mut self.model.item_name,
            item_name.filter(|_| popup.is_none()),
        );
        changed
    }

    /// Resolves chat only when its bounded row identities, expiry, language or settings change.
    fn refresh_chat(
        &mut self,
        runtime: &UiRuntime,
        clock: &FrameClock,
        settings: &SettingsOptions,
        reset: bool,
    ) -> bool {
        let hidden = settings.value(SettingId::HideChat) != 0;
        let mention_code = settings.mentions_color_code();
        let options = (
            settings.chat_lifetime(),
            settings.chat_color_code(),
            mention_code,
            hidden,
        );
        // Test the candidate expiry itself to preserve the seconds comparison's rounding
        // without waking on each millisecond either side of it.
        let shown_millis = ((options.0 + 1.0) * 1_000.0).max(0.0) as u64;
        let shows = |received_millis: u64| {
            let leaves = received_millis.saturating_add(shown_millis);
            let rounds_late = seconds(received_millis) > seconds(leaves) - options.0 - 1.0;
            clock.before(leaves.saturating_add(u64::from(rounds_late)))
        };
        let rows = || {
            runtime
                .chat()
                .observed_rows()
                .skip(
                    runtime
                        .chat()
                        .messages()
                        .len()
                        .saturating_sub(MAX_CHAT_LINES),
                )
                .filter(|(_, line)| !hidden && shows(line.received_millis))
        };
        let mut changed = replace(
            &mut self.model.chat_color,
            ui_screens::settings_chat::default_color(settings),
        );
        changed |= replace(&mut self.model.chat_mention_color, Some(mention_code));
        changed |= replace(
            &mut self.model.chat_mentions_only_self,
            settings.mentions_only_self(),
        );
        changed |= replace(
            &mut self.model.chat_local_player,
            Arc::clone(&runtime.session.local_player_display_name),
        );
        // Check row identity and advance future timestamps in the same pass.
        let mut retained = self.chat_rows.iter().zip(&mut self.model.chat);
        let reuse = !reset
            && self.chat_options == Some(options)
            && rows().all(|(id, line)| {
                let Some((&old, model)) = retained.next() else {
                    return false;
                };
                if old != id {
                    return false;
                }
                changed |= replace(&mut model.born, seconds(born(clock, line.received_millis)));
                true
            })
            && retained.next().is_none();
        if !reuse {
            // Both windows are ordered by immutable row id, even when timestamps go
            // backwards. Merge them once so a new line only resolves its own text.
            let mut previous = self
                .chat_rows
                .drain(..)
                .zip(self.model.chat.drain(..))
                .collect::<Vec<_>>()
                .into_iter()
                .peekable();
            for (id, line) in rows() {
                let born = born(clock, line.received_millis);
                while previous.next_if(|(old, _)| *old < id).is_some() {}
                let text = match previous.next_if(|(old, _)| *old == id) {
                    Some((_, message)) if !reset => message.text,
                    _ => {
                        #[cfg(test)]
                        {
                            self.chat_resolutions += 1;
                        }
                        resolve_chat_line(line, |key| runtime.translation(key)).into_owned()
                    }
                };
                self.chat_rows.push(id);
                self.model.chat.push(Timed {
                    text,
                    born: seconds(born),
                });
            }
            self.chat_options = Some(options);
            changed = true;
        }
        changed |= replace(
            &mut self.model.chat_visible,
            !hidden && !runtime.chat_focused() && !runtime.inventory_open(),
        );
        changed |= replace(&mut self.model.chat_lifetime, options.0);
        changed |= replace(
            &mut self.model.chat_background_opacity,
            f64::from(settings.value(SettingId::ChatBackgroundOpacity)) / 100.0,
        );
        changed |= replace(
            &mut self.model.chat_text,
            ui_screens::settings_chat::chat_text(settings),
        );
        changed
    }
}

/// The popup and jukebox popup gameplay lets show: spectators see neither, and changing the
/// selected item dismisses an earlier popup.
pub(super) fn popups<'a>(
    player: &player_state::PlayerState,
    runtime: &'a UiRuntime,
) -> [Option<&'a TimedText>; 2] {
    if !popups_allowed(player.facts.player_game_mode()) {
        return [None; 2];
    }
    let changed = runtime.selected_item_changed_millis();
    let popup = runtime
        .hud()
        .popup_request()
        .filter(|text| changed.is_none_or(|changed| text.started_millis >= changed));
    [popup, runtime.hud().jukebox_popup_request()]
}

/// A server text and the millisecond its default timer ends.
type LatestText<'a> = (&'a Arc<str>, u64);

/// The latest text of each channel, in [`HudText`] order. An empty one still replaces the last.
/// Packs may keep a label on the latest title after its own control is gone.
pub(super) fn latest_texts<'a>(
    player: &player_state::PlayerState,
    runtime: &'a UiRuntime,
) -> [(HudText, Option<LatestText<'a>>); 6] {
    let hud = runtime.hud();
    let [popup, jukebox] = popups(player, runtime);
    let expires = |text: Option<&TimedText>| text.map_or(0, |text| text.expires_millis);
    let request = |text: Option<&'a TimedText>| text.map(|text| (&text.text, text.expires_millis));
    let title = hud.latest_title().map(|text| (text, expires(hud.title())));
    let subtitle = hud
        .latest_subtitle()
        .map(|text| (text, expires(hud.subtitle())));
    [
        (HudText::Title, title),
        (HudText::Subtitle, subtitle),
        (HudText::ActionBar, request(hud.actionbar_request())),
        (HudText::Tip, request(hud.tip_request())),
        (HudText::Popup, request(popup)),
        (HudText::JukeboxPopup, request(jukebox)),
    ]
}

/// Replaces a cheap semantic value and reports whether its bindings need refreshing.
fn replace<T: PartialEq>(value: &mut T, next: T) -> bool {
    if *value == next {
        false
    } else {
        *value = next;
        true
    }
}

/// A chat row's clock: its arrival, or the time itself while that is still ahead.
fn born(clock: &FrameClock, received_millis: u64) -> u64 {
    if clock.before(received_millis) {
        clock.motion_millis()
    } else {
        received_millis
    }
}

/// Converts the HUD's millisecond clock to template seconds.
pub(super) fn seconds(millis: u64) -> f64 {
    millis as f64 / 1_000.0
}

/// Retains full pack binding inputs after native title instances finish their fades.
fn refresh_controller_text(model: &mut Option<String>, input: &str) -> bool {
    let input = bounded_text(input, protocol::MAX_UI_TEXT_BYTES);
    if model.as_deref() == Some(input) {
        return false;
    }
    *model = Some(input.to_owned());
    true
}

/// Allocates bounded timed text only when its visible content or creation clock changes.
fn refresh_timed(model: &mut Option<Timed>, input: Option<(&str, u64)>) -> bool {
    let input = input.map(|(text, born)| {
        (
            bounded_text(text, protocol::MAX_UI_TEXT_BYTES),
            seconds(born),
        )
    });
    if model.as_ref().map(|text| (text.text.as_str(), text.born)) == input {
        return false;
    }
    *model = input.map(|(text, born)| Timed {
        text: text.to_owned(),
        born,
    });
    true
}

/// Preserves title request identity even when consecutive requests contain the same text.
fn refresh_title(
    model: &mut Option<HudTitle>,
    title: Option<&TimedText>,
    subtitle: Option<&TimedText>,
) -> bool {
    let Some(title) = title else {
        return model.take().is_some();
    };
    let text = bounded_text(&title.text, protocol::MAX_UI_TEXT_BYTES);
    let subtitle = subtitle.map_or("", |text| {
        bounded_text(&text.text, protocol::MAX_UI_TEXT_BYTES)
    });
    let fade_in = seconds(title.fade_in_millis);
    let fade_out = seconds(title.fade_out_millis);
    let total = title.expires_millis.saturating_sub(title.started_millis);
    let stay = seconds(total.saturating_sub(title.fade_in_millis + title.fade_out_millis));
    let born = seconds(title.started_millis);
    if model.as_ref().is_some_and(|model| {
        model.creation_id == title.fifo_sequence
            && model.title == text
            && model.subtitle == subtitle
            && model.fade_in == fade_in
            && model.stay == stay
            && model.fade_out == fade_out
            && model.born == born
    }) {
        return false;
    }
    *model = Some(HudTitle {
        creation_id: title.fifo_sequence,
        title: text.to_owned(),
        subtitle: subtitle.to_owned(),
        fade_in,
        stay,
        fade_out,
        born,
    });
    true
}

#[cfg(test)]
mod tests;

/// Exercises production world-text visibility without constructing the rest of a frame.
#[cfg(test)]
pub(super) fn world_text_lines_for_frame(
    runtime: &UiRuntime,
    frame: &HudFrame,
) -> (Option<String>, Option<String>) {
    world_text_lines(runtime, world_text_input(runtime, frame))
}

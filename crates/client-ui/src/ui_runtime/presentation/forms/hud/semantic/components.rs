//! Formatting performed only when a retained HUD component changes.

use json_ui::{BossBar, Sidebar};

use super::super::super::super::{
    HudFrame, bounded_visible_text, hud_layout,
    retained_hud::{PresentedScoreValue, PresentedScoreboard},
};
use crate::ui_runtime::UiRuntime;

/// Cheap visible identities for the translated position and days lines.
#[derive(Clone, Copy, Default, PartialEq)]
pub(super) struct WorldTextInput {
    position: Option<[i32; 3]>,
    days: Option<f64>,
}

impl WorldTextInput {
    /// Whether the position line shows.
    pub(super) fn shows_position(self) -> bool {
        self.position.is_some()
    }

    /// These lines without the position line, as a mod that hides it requests.
    pub(super) fn without_position(self) -> Self {
        Self {
            position: None,
            ..self
        }
    }
}

/// Projects visibility and day boundaries without formatting any text.
pub(super) fn world_text_input(runtime: &UiRuntime, frame: &HudFrame) -> WorldTextInput {
    let alive = runtime
        .session
        .last_known_local_player_alive
        .unwrap_or(true);
    let rules = runtime.gameplay_hud();
    WorldTextInput {
        position: frame
            .player_block
            .filter(|_| alive && (rules.show_coordinates() || frame.holding_filled_map)),
        days: frame
            .days_played
            .filter(|_| alive && rules.show_days_played()),
    }
}

/// Formats visible world lines using the current language tables.
pub(super) fn world_text_lines(
    runtime: &UiRuntime,
    input: WorldTextInput,
) -> (Option<String>, Option<String>) {
    let translate = |key: &str, fallback: &str, arguments: &[String]| {
        let template = runtime
            .translation(key)
            .map_or_else(|| fallback.to_owned(), |text| text.to_string());
        protocol::format_translation(&template, arguments)
    };
    let position = input.position.map(|block| {
        translate(
            "map.position",
            "Position: %s, %s, %s",
            &block.map(|axis| axis.to_string()),
        )
    });
    let days = input.days.map(|days| {
        if days < 0.0 {
            translate("hudScreen.daysPlayed.overflow", "Too many to count!", &[])
        } else {
            translate(
                "hudScreen.daysPlayed",
                "Days played: %s",
                &[format!("{days:.0}")],
            )
        }
    });
    (position, days)
}

/// Reuses row storage and invalidates bindings only for visible changes in display order.
pub(super) fn refresh_sidebar(
    model: &mut Option<Sidebar>,
    scoreboard: Option<&PresentedScoreboard>,
) -> bool {
    let Some(scoreboard) = scoreboard else {
        return model.take().is_some();
    };
    let mut changed = model.is_none();
    let sidebar = model.get_or_insert_with(Sidebar::default);
    changed |= update_text(&mut sidebar.title, bounded_visible_text(&scoreboard.title));
    changed |= sidebar.rows.len() != scoreboard.rows.len();
    sidebar
        .rows
        .resize_with(scoreboard.rows.len(), Default::default);
    for ((label, score), row) in sidebar.rows.iter_mut().zip(&scoreboard.rows) {
        changed |= update_text(label, bounded_visible_text(&row.label));
        changed |= match &row.value {
            PresentedScoreValue::Text(text) => update_text(score, bounded_visible_text(text)),
            PresentedScoreValue::Hearts {
                full_hearts,
                half_heart,
            } => {
                let halves = u32::from(*full_hearts) * 2 + u32::from(*half_heart);
                update_text(score, &halves.to_string())
            }
        };
    }
    changed
}

/// Keeps the existing allocation when a scoreboard cell changes.
fn update_text(current: &mut String, value: &str) -> bool {
    if current == value {
        return false;
    }
    value.clone_into(current);
    true
}

/// Formats one retained boss bar without changing its stable store ordering.
pub(super) fn boss_model(bar: &ui::BossBarView) -> BossBar {
    let [r, g, b, _] = hud_layout::BOSS_TINTS
        .iter()
        .find(|(color, _)| *color == bar.style.color)
        .map_or([255; 4], |(_, rgba)| *rgba);
    BossBar {
        name: bounded_visible_text(&bar.title).to_owned(),
        progress: f64::from(bar.health),
        color: format!("#{r:02x}{g:02x}{b:02x}"),
        notches: match bar.style.overlay {
            ui::BossOverlay::Progress => 0,
            ui::BossOverlay::Notched6 => 6,
            ui::BossOverlay::Notched10 => 10,
            ui::BossOverlay::Notched12 => 12,
            ui::BossOverlay::Notched20 => 20,
        },
    }
}

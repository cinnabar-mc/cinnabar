//! What the HUD's native renderers draw each frame: health, armor, hunger,
//! mount-health and air rows, status effects, the mount jump bar, the
//! crosshair and the vignette, laid out relative to each JSON-UI renderer's control. Heart
//! rows and absorption sprites follow the Bedrock HUD's display rules.

use crate::ui_runtime::{gameplay_authority::MILLIS_PER_SERVER_TICK, gameplay_hud::HeartVariant};
use assets::HudTextureRole;

use super::{
    super::frame_clock::FrameClock,
    HudFrame, HudTexturePages, UiRuntime,
    pinned::{
        MAX_HEART_ROWS, MAX_MOUNT_HEARTS, effect_blink_alpha, effect_icon_role, heart_role,
        java_effect_blink_alpha,
    },
};
use ui_screens::hud_renderers::{
    Cell, EffectIcon, HEART_COLUMNS, HEART_ROW_PITCH, HeartPaint, HudPaint, HungerPaint,
    MobEffects, SheetSprite, vignette,
};

/// The `textures/ui` path a HUD role was compiled from.
fn path(role: HudTextureRole) -> &'static str {
    let source = role.source_path();
    source.strip_suffix(".png").unwrap_or(source)
}

/// The hardcore variant of a heart foreground, which lives in `textures/ui/hardcore/`.
fn hardcore_path(role: HudTextureRole) -> Option<&'static str> {
    assets::hud_extras::HudExtraRole::for_heart(role)?
        .source_path()
        .strip_suffix(".png")
}

/// Health plus absorption in hearts, and the row pitch the stacked rows use.
struct HeartRows {
    current: u32,
    maximum: u32,
    absorption: u32,
    health_hearts: u32,
    total: u32,
    rows: u32,
    pitch: f32,
}

/// Quantizes health and absorption into the native renderer's heart rows.
fn heart_rows(runtime: &UiRuntime) -> Option<HeartRows> {
    let health = runtime.hud().health()?;
    let scale = u32::from(health.scale()).max(1);
    // Half-heart units on the reference 20-point scale.
    let current = u32::from(health.current()).div_ceil(scale);
    let maximum = u32::from(health.maximum()).div_ceil(scale);
    let absorption = runtime
        .hud()
        .absorption()
        .map(|stat| u32::from(stat.current()).div_ceil(u32::from(stat.scale()).max(1)))
        .unwrap_or(0);
    let health_hearts = maximum
        .div_ceil(2)
        .min(u32::from(MAX_HEART_ROWS) * HEART_COLUMNS);
    let total = (health_hearts + absorption.div_ceil(2)).max(1);
    let rows = total.div_ceil(HEART_COLUMNS).max(1);
    let pitch = HEART_ROW_PITCH;
    Some(HeartRows {
        current,
        maximum,
        absorption,
        health_hearts,
        total,
        rows,
        pitch,
    })
}

/// Whether health is low enough to move the hearts by the game tick, whatever the effects.
pub(in crate::ui_runtime) fn low_hearts_move(runtime: &UiRuntime) -> bool {
    heart_rows(runtime).is_some_and(|rows| {
        HeartPaint {
            current: rows.current,
            absorption: rows.absorption,
            ..HeartPaint::default()
        }
        .moves()
    })
}

/// Capture the frame's native HUD art.
pub(in super::super) fn capture(
    player_runtime: &player_state::PlayerState,
    runtime: &UiRuntime,
    frame: &HudFrame,
    clock: &FrameClock,
    sheet: Option<&HudTexturePages>,
    options: &launcher::menu::settings_options::SettingsOptions,
) -> HudPaint {
    use launcher::menu::settings_options::{
        INVERT_CROSSHAIR_OPTION, THIRD_PERSON_CROSSHAIR_OPTION,
    };
    // Moving hearts read every tick themselves; the rest changes only with the effects.
    let now_tick = runtime.effects_tick_at(clock);
    let mode_allows_hotbar = player_runtime
        .facts
        .player_game_mode()
        .is_none_or(|mode| mode.shows_hotbar());
    let mut paint = HudPaint {
        effects: effects(runtime, now_tick),
        java_effects: java_effects(runtime, now_tick),
        hotbar_cooldowns: frame.hotbar_cooldowns,
        locator: frame
            .locator_view
            .filter(|_| {
                mode_allows_hotbar
                    && frame.mount_jump.is_none()
                    && runtime.session.locator.visible_at(frame.dimension, clock)
            })
            .map(|view| runtime.session.locator.paint(view, frame.dimension)),
        // The third-person preference never overrides the spectator gate.
        crosshair: sheet
            .filter(|_| {
                (frame.first_person || options.value(THIRD_PERSON_CROSSHAIR_OPTION.id) != 0)
                    && mode_allows_hotbar
            })
            .map(|sheet| sheet_sprite(sheet, HudTextureRole::Crosshair)),
        crosshair_blend: if options.value(INVERT_CROSSHAIR_OPTION.id) != 0 {
            ui::UiBlendMode::Invert
        } else {
            ui::UiBlendMode::Alpha
        },
        // Unsmoothed here; the HUD paint smooths it.
        vignette: vignette_target(frame, clock, options),
        ..HudPaint::default()
    };
    if !player_runtime.facts.survival_stats_visible() {
        return paint;
    }
    if let Some(rows) = heart_rows(runtime) {
        paint.hearts = hearts(runtime, clock, &rows, now_tick);
        paint.armor = armor(runtime, &rows);
        // The effect column's top band counts health and absorption at full maximum,
        // plus the armor row only while armor is worn (empty icons draw regardless).
        paint.effects.status_rows = (rows.maximum + rows.absorption)
            .div_ceil(2)
            .div_ceil(HEART_COLUMNS)
            + u32::from(
                runtime
                    .hud()
                    .armor()
                    .is_some_and(|armor| armor.current() > 0),
            );
    }
    match frame.mount_health {
        Some(health) => paint.mount_hearts = mount_hearts(health, frame.mount_flash),
        None => paint.hunger = hunger(runtime, now_tick),
    }
    paint.bubbles = bubbles(runtime);
    paint.stamina = runtime.hud().stamina().map(|units| {
        let ceiling = runtime.hud().hunger().map_or(1.0, |hunger| {
            f32::from(hunger.current()) / f32::from(hunger.maximum().max(1))
        });
        (units / client_world::MAX_STAMINA, ceiling)
    });
    if let (Some(charge), Some(sheet)) = (frame.mount_jump, sheet) {
        let steps = JUMP_BAR_STEPS;
        let filled = (charge.clamp(0.0, 1.0) * (steps + 1.0))
            .floor()
            .clamp(0.0, steps)
            / steps;
        paint.mount_jump = Some((
            sheet_sprite(sheet, HudTextureRole::MountJumpBackground),
            sheet_sprite(sheet, HudTextureRole::MountJumpProgress),
            filled,
        ));
    }
    paint
}

/// The light the vignette settles at, or none while the graphics mode or an unlit world hides it.
pub(in super::super) fn vignette_target(
    frame: &HudFrame,
    clock: &FrameClock,
    options: &launcher::menu::settings_options::SettingsOptions,
) -> Option<f32> {
    use launcher::menu::settings_options::SettingId;
    frame
        .ambient_brightness
        .filter(|_| options.value(SettingId::GraphicsMode) != 0)
        .map(|brightness| {
            let asleep = frame.sleep.ticks_asleep(clock, vignette::FULL_SLEEP_TICKS);
            vignette::target_light(brightness, asleep)
        })
}

/// Fill steps of the mount jump bar, one per GUI pixel of its 182-pixel artwork; the charge
/// fills `floor(charge * 183)` of them.
const JUMP_BAR_STEPS: f32 = 182.0;

fn sheet_sprite(sheet: &HudTexturePages, role: HudTextureRole) -> SheetSprite {
    SheetSprite {
        page: sheet.page,
        uv: sheet.uv(role),
    }
}

/// Retains heart totals and sprite variants without allocating offscreen cells.
fn hearts(
    runtime: &UiRuntime,
    clock: &FrameClock,
    rows: &HeartRows,
    now_tick: Option<u64>,
) -> HeartPaint {
    let variant = runtime.gameplay_hud().heart_variant(now_tick);
    let damage = runtime.flashing_damage();
    let hardcore = runtime.gameplay_hud().hardcore();
    let sprite = |role: HudTextureRole| {
        let mut cell = Cell::icon([0.0; 2], path(role));
        cell.preferred = hardcore.then(|| hardcore_path(role)).flatten();
        Some(cell)
    };
    let (abs_full, abs_half) = if variant == HeartVariant::Withered {
        (
            HudTextureRole::WitherHeartFull,
            HudTextureRole::WitherHeartHalf,
        )
    } else {
        (
            HudTextureRole::AbsorptionHeartFull,
            HudTextureRole::AbsorptionHeartHalf,
        )
    };
    let mut paint = HeartPaint {
        current: rows.current,
        previous: damage.map_or(0, |damage| {
            (damage.previous_health.max(0.0).ceil() as u32).min(rows.maximum)
        }),
        absorption: rows.absorption,
        health_hearts: rows.health_hearts,
        total: rows.total,
        tick: 0,
        regenerating: runtime.gameplay_hud().regeneration_active(now_tick),
        sprites: [
            Some(Cell {
                preferred: (damage.is_none() && variant == HeartVariant::Poisoned)
                    .then_some("textures/ui/poison_heart_background"),
                ..Cell::icon(
                    [0.0; 2],
                    if damage.is_some() {
                        "textures/ui/heart_blink"
                    } else {
                        path(HudTextureRole::HeartBackground)
                    },
                )
            }),
            heart_role(variant, None, 2).and_then(sprite),
            heart_role(variant, None, 1).and_then(sprite),
            sprite(abs_full),
            sprite(abs_half),
            damage
                .and_then(|_| heart_role(variant, Some(true), 2))
                .and_then(sprite),
            damage
                .and_then(|_| heart_role(variant, Some(true), 1))
                .and_then(sprite),
        ],
    };
    // Still hearts leave the tick unread, so it does not end the frame.
    if paint.moves() {
        paint.tick = runtime
            .estimated_server_tick_at(clock)
            .unwrap_or_else(|| clock.steps_since(0, MILLIS_PER_SERVER_TICK));
    }
    paint
}

/// Armor sits one row above the highest heart row; empty icons draw while no armor is worn.
fn armor(runtime: &UiRuntime, rows: &HeartRows) -> Vec<Cell> {
    let points = runtime.hud().armor().map_or(0, |armor| {
        u32::from(armor.current()).div_ceil(u32::from(armor.scale()).max(1))
    });
    let y = -((rows.rows - 1) as f32) * rows.pitch - 10.0;
    (0..10u32)
        .map(|index| {
            let role = match points.saturating_sub(index * 2) {
                0 => HudTextureRole::ArmorEmpty,
                1 => HudTextureRole::ArmorHalf,
                _ => HudTextureRole::ArmorFull,
            };
            Cell::icon([index as f32 * 8.0, y], path(role))
        })
        .collect()
}

/// Capture hunger textures and authoritative food state independently of packet timing.
fn hunger(runtime: &UiRuntime, now_tick: Option<u64>) -> HungerPaint {
    let Some(hunger) = runtime.hud().hunger() else {
        return HungerPaint::default();
    };
    let current = u32::from(hunger.current()).div_ceil(u32::from(hunger.scale()).max(1));
    let affected = runtime.gameplay_hud().hunger_effect_active(now_tick);
    let roles = if affected {
        [
            HudTextureRole::HungerEffectBackground,
            HudTextureRole::HungerEffectFull,
            HudTextureRole::HungerEffectHalf,
        ]
    } else {
        [
            HudTextureRole::HungerBackground,
            HudTextureRole::HungerFull,
            HudTextureRole::HungerHalf,
        ]
    };
    let mut sprites = roles.map(|role| Cell::icon([0.0; 2], path(role)));
    if runtime.flashing_damage().is_some() {
        sprites[0].preferred = Some("textures/ui/hunger_blink");
        if affected {
            sprites[1].preferred = Some("textures/ui/hunger_effect_flash_full");
            sprites[2].preferred = Some("textures/ui/hunger_effect_flash_half");
        }
    }
    HungerPaint {
        current,
        saturation_empty: runtime.gameplay_hud().saturation_empty(),
        sprites: Some(sprites),
    }
}

/// Mount hearts replace the hunger row while riding, capped at 30 over three rows.
fn mount_hearts((current, maximum): (f32, f32), flash: Option<f32>) -> Vec<Cell> {
    let previous = flash.unwrap_or_default().clamp(0.0, maximum).ceil() as u32;
    let hearts = (((maximum + 0.5) / 2.0) as u16).clamp(1, MAX_MOUNT_HEARTS);
    let filled = current.clamp(0.0, maximum).ceil() as u32;
    let mut cells = Vec::new();
    for index in 0..u32::from(hearts) {
        let at = [
            -8.0 - (index % HEART_COLUMNS) as f32 * 8.0,
            -((index / HEART_COLUMNS) as f32) * 10.0,
        ];
        cells.push(Cell {
            preferred: flash.map(|_| "textures/ui/heart_blink"),
            ..Cell::icon(at, path(HudTextureRole::HeartBackground))
        });
        let points = previous.saturating_sub(index * 2);
        if points > 0 {
            let (preferred, fallback) = if points == 1 {
                (
                    "textures/ui/horse_heart_flash_half",
                    HudTextureRole::HeartFlashHalf,
                )
            } else {
                (
                    "textures/ui/horse_heart_flash",
                    HudTextureRole::HeartFlashFull,
                )
            };
            cells.push(Cell {
                preferred: Some(preferred),
                ..Cell::icon(at, path(fallback))
            });
        }
        let role = match filled.saturating_sub(index * 2) {
            0 => None,
            1 => Some(HudTextureRole::MountHeartHalf),
            _ => Some(HudTextureRole::MountHeartFull),
        };
        if let Some(role) = role {
            cells.push(Cell::icon(at, path(role)));
        }
    }
    cells
}

/// Air bubbles while submerged (air below its maximum), with the popping tail.
fn bubbles(runtime: &UiRuntime) -> Vec<Cell> {
    let Some(air) = runtime.hud().air() else {
        return Vec::new();
    };
    let current = u32::from(air.current());
    let maximum = u32::from(air.maximum()).max(1);
    if current >= maximum {
        return Vec::new();
    }
    let full = (current.saturating_sub(2) * 10).div_ceil(maximum);
    let popping = (current * 10).div_ceil(maximum).saturating_sub(full);
    (0..(full + popping).min(10))
        .map(|index| {
            let role = if index < full {
                HudTextureRole::BubbleFull
            } else {
                HudTextureRole::BubblePop
            };
            Cell::icon([-8.0 - index as f32 * 8.0, 0.0], path(role))
        })
        .collect()
}

/// The Java layout: beneficial row, then harmful, leftward from the control's
/// top-right corner, each a 24x24 background under an 18x18 icon, blinking before expiry.
fn java_effects(runtime: &UiRuntime, now_tick: Option<u64>) -> Vec<Cell> {
    let mut rows: [Vec<_>; 2] = [Vec::new(), Vec::new()];
    for effect in runtime.gameplay_hud().effects() {
        if !effect.visible_at_tick(now_tick) || effect_icon_role(effect.effect_id).is_none() {
            continue;
        }
        rows[usize::from(
            assets::effect_descriptor(effect.effect_id)
                .is_some_and(|descriptor| descriptor.harmful),
        )]
        .push(effect);
    }
    let mut cells = Vec::new();
    for (row, effects) in rows.iter_mut().enumerate() {
        effects.sort_by_key(|effect| effect.effect_id);
        let y = 1.0 + row as f32 * 25.0;
        for (column, effect) in effects.iter().enumerate() {
            let x = -25.0 * (column as f32 + 1.0);
            let alpha = java_effect_blink_alpha(effect, now_tick);
            let background = if effect.ambient {
                HudTextureRole::EffectBackgroundAmbient
            } else {
                HudTextureRole::EffectBackground
            };
            cells.push(Cell {
                size: [24.0, 24.0],
                alpha,
                ..Cell::icon([x, y], path(background))
            });
            if let Some(icon) = effect_icon_role(effect.effect_id) {
                cells.push(Cell {
                    size: [18.0, 18.0],
                    alpha,
                    ..Cell::icon([x + 3.0, y + 3.0], path(icon))
                });
            }
        }
    }
    cells
}

/// Visible effects in ascending effect-id order, the order vanilla's column uses.
fn effects(runtime: &UiRuntime, now_tick: Option<u64>) -> MobEffects {
    let mut effects: Vec<_> = runtime
        .gameplay_hud()
        .effects()
        .iter()
        .filter(|effect| effect.visible_at_tick(now_tick))
        .filter_map(|effect| Some((effect, effect_icon_role(effect.effect_id)?)))
        .collect();
    effects.sort_by_key(|(effect, _)| effect.effect_id);
    let icons = effects
        .into_iter()
        .map(|(effect, icon)| EffectIcon {
            background: path(if effect.ambient {
                HudTextureRole::EffectBackgroundAmbient
            } else {
                HudTextureRole::EffectBackground
            }),
            icon: path(icon),
            alpha: effect_blink_alpha(effect, now_tick),
        })
        .collect();
    MobEffects {
        icons,
        status_rows: 0,
    }
}

#[cfg(test)]
mod absorption_tests;
#[cfg(test)]
mod tick_tests;

//! Settings controls share vanilla's rail, thumb, bevel and focus geometry.

use super::super::motion::{Kind, mix, opacity};
use super::super::paint::{Bounds, Canvas};
use super::super::theme::{self, EDGE, Rgba};
use super::super::widgets::Interaction;
use crate::images::{SWITCH_OFF_IMAGE, SWITCH_ON_IMAGE};
use launcher::menu::{MenuAction, MenuView};
use ui_engine::engine::screen::PaintError;

const RAIL_OFF: Rgba = theme::DISABLED.shadow;

fn thumb(
    canvas: &mut Canvas<'_>,
    b: Bounds,
    state: Interaction,
    enabled: bool,
    disabled_specular: bool,
) -> Result<(), PaintError> {
    let motion = canvas.feedback(state, enabled, false, Kind::Thumb);
    let role = if enabled {
        theme::SECONDARY
    } else {
        theme::DISABLED
    };
    let role = canvas.role(role);
    canvas.fill(b, role.border)?;
    let edge = canvas.r(EDGE);
    let face = [
        b[0] + edge,
        b[1] + edge,
        b[2] - edge,
        b[3] - edge - canvas.r(0.4),
    ];
    canvas.fill([face[0], face[3], face[2], b[3] - edge], role.shadow)?;
    canvas.fill(face, motion.color(role.fill, role.hovered, role.pressed))?;
    let specular = if !enabled && disabled_specular {
        theme::SECONDARY.specular
    } else {
        std::array::from_fn(|index| {
            mix(
                role.specular[index],
                role.specular_hovered[index],
                motion.hover,
            )
        })
    };
    canvas.specular(face, specular[0], specular[1])?;
    if motion.focus > 0.0 {
        let outset = canvas.r(0.4);
        canvas.frame(
            [b[0] - outset, b[1] - outset, b[2] + outset, b[3] + outset],
            EDGE,
            opacity(theme::OUTLINE, motion.focus),
        )?;
    }
    Ok(())
}

pub(crate) fn toggle_control(
    canvas: &mut Canvas<'_>,
    view: &MenuView,
    at: [f32; 2],
    on: bool,
    action: MenuAction,
    enabled: bool,
) -> Result<(), PaintError> {
    let knob = canvas.transitions.as_deref_mut().map_or(
        super::super::transitions::switch_target(on),
        |transitions| {
            transitions.switch(action, on, view.settings.control_activation, canvas.seconds)
        },
    );
    let state = canvas.switch_interaction(view, Some(action));
    toggle_at(canvas, at, knob, state, enabled)
}

/// A switch that takes no input, such as a setting fixed once the world exists.
pub(super) fn fixed_toggle(
    canvas: &mut Canvas<'_>,
    at: [f32; 2],
    on: bool,
) -> Result<(), PaintError> {
    let knob = super::super::transitions::switch_target(on);
    toggle_at(canvas, at, knob, Interaction::default(), false)
}

/// Draws a switch at `at` with its knob `knob` rem from the left; the caller owns input.
pub(crate) fn toggle_at(
    canvas: &mut Canvas<'_>,
    at: [f32; 2],
    knob: f32,
    state: Interaction,
    enabled: bool,
) -> Result<(), PaintError> {
    let [x, y] = at;
    let rail = [
        x + canvas.r(0.2),
        y + canvas.r(0.2),
        x + canvas.r(6.2),
        y + canvas.r(3.0),
    ];
    canvas.fill(rail, if enabled { theme::BORDER } else { RAIL_OFF })?;
    let edge = canvas.r(EDGE);
    let face = [
        rail[0] + edge,
        rail[1] + edge,
        rail[2] - edge,
        rail[3] - edge,
    ];
    let middle = (face[0] + face[2]) * 0.5;
    canvas.fill(
        [face[0], face[1], middle, face[3]],
        if enabled {
            theme::PRIMARY_ROLE.fill
        } else {
            theme::DISABLED.fill
        },
    )?;
    canvas.fill(
        [middle, face[1], face[2], face[3]],
        if enabled {
            RAIL_OFF
        } else {
            theme::DISABLED.fill
        },
    )?;
    if enabled {
        canvas.specular(face, [255, 255, 255, 51], [255, 255, 255, 26])?;
    }
    for symbol_on in [true, false] {
        let symbol = [
            x + canvas.r(if symbol_on { 1.6 } else { 4.0 }),
            y + canvas.r(1.0),
        ];
        let glyph = [
            symbol[0],
            symbol[1],
            symbol[0] + canvas.r(if symbol_on { EDGE } else { 1.2 }),
            symbol[1] + canvas.r(1.2),
        ];
        let key = if symbol_on {
            SWITCH_ON_IMAGE
        } else {
            SWITCH_OFF_IMAGE
        };
        let symbol_color = if enabled {
            if symbol_on {
                theme::TEXT
            } else {
                [36, 36, 37, 255]
            }
        } else if symbol_on {
            [102, 102, 102, 255]
        } else {
            [109, 109, 109, 255]
        };
        let symbol_color = canvas.appearance.ink(symbol_color);
        if !canvas.masked_sprite(key, glyph, symbol_color)? {
            if symbol_on {
                canvas.fill(glyph, symbol_color)?;
            } else {
                canvas.frame(glyph, EDGE, symbol_color)?;
            }
        }
    }
    let knob_x = x + canvas.r(knob);
    thumb(
        canvas,
        [knob_x, y, knob_x + canvas.r(3.2), y + canvas.r(3.2)],
        state,
        enabled,
        false,
    )
}

/// A slider's stops and where its thumb rests.
pub(super) struct Rail<'a> {
    pub(super) actions: &'a [MenuAction],
    /// The live value, which may sit between two stops.
    pub(super) current: MenuAction,
    pub(super) fraction: f32,
    /// Where marks are drawn between the ends, as fractions of the rail.
    pub(super) marks: &'a [f32],
}

/// Draws a rail whose thumb rests on stop `selected`, with a mark at each stop if `show_steps`.
pub(super) fn slider(
    canvas: &mut Canvas<'_>,
    view: &MenuView,
    b: Bounds,
    actions: &[MenuAction],
    selected: usize,
    show_steps: bool,
) -> Result<(), PaintError> {
    let Some(last) = actions.len().checked_sub(1) else {
        return Ok(());
    };
    let selected = selected.min(last);
    let fraction = |stop: usize| stop as f32 / last.max(1) as f32;
    let marks: Vec<f32> = if show_steps {
        (1..last).map(fraction).collect()
    } else {
        Vec::new()
    };
    rail(
        canvas,
        view,
        b,
        &Rail {
            actions,
            current: actions[selected],
            fraction: fraction(selected),
            marks: &marks,
        },
    )
}

/// Draws a slider's rail and thumb and takes presses on its stops.
pub(super) fn rail(
    canvas: &mut Canvas<'_>,
    view: &MenuView,
    b: Bounds,
    &Rail {
        actions,
        current,
        fraction: resting,
        marks,
    }: &Rail<'_>,
) -> Result<(), PaintError> {
    if actions.is_empty() {
        return Ok(());
    }
    let [start, end] = slider_travel(canvas, b);
    let half = start - b[0];
    let travel = end - start;
    let index = actions[0].settings_slider_row();
    let pointer = view
        .settings
        .slider_pointer
        .filter(|pointer| Some(pointer.option) == index && pointer.fraction.is_finite());
    let target = pointer.map_or(resting, |pointer| pointer.fraction.clamp(0.0, 1.0));
    let fraction = match (canvas.transitions.as_deref_mut(), index) {
        (Some(transitions), Some(index))
            if pointer.is_some() && matches!(actions[0], MenuAction::SettingsScale(_)) =>
        {
            transitions.drag_slider(index, target, canvas.seconds)
        }
        (Some(transitions), Some(index)) => transitions.slider(
            index,
            target,
            pointer.is_some_and(|pointer| pointer.mouse_input),
            canvas.seconds,
        ),
        _ => target,
    };
    // Focus on a value between two stops is still focus on this slider.
    let same = |focus: MenuAction| {
        actions.contains(&focus) || index.is_some() && focus.settings_slider_row() == index
    };
    let state = Interaction {
        action: Some(current),
        hovered: (view.settings.slider_pointer.is_none()
            && index.is_some_and(|index| view.settings.slider_hovered == Some(index)))
            || pointer.is_some()
            || index.is_some_and(|index| view.settings.slider_selected == Some(index)),
        pressed: false,
        focused: view.navigation_focus_visible && view.focused_action.is_some_and(same),
    };
    let enabled = actions.len() > 1;
    let thumb_bounds = if matches!(actions[0], MenuAction::SettingsScale(_))
        && pointer.is_some_and(|pointer| pointer.captured_track.is_some())
    {
        None
    } else {
        Some(slider_face(canvas, b, fraction, marks, state, enabled)?)
    };
    if enabled {
        let track = [b[0] + half, b[1], b[2] - half, b[3]];
        canvas.slider_track(actions[0], track, thumb_bounds)?;
        canvas.focus_target(current, track)?;
    }
    if actions.len() <= 1 {
        return Ok(());
    }
    let capture_focus = canvas.capture_focus;
    canvas.capture_focus = false;
    let result = actions.iter().enumerate().try_for_each(|(index, action)| {
        let steps = actions.len().saturating_sub(1) as f32;
        let left = if index == 0 {
            b[0]
        } else {
            b[0] + half + travel * (index as f32 - 0.5) / steps
        };
        let right = if index + 1 == actions.len() {
            b[2]
        } else {
            b[0] + half + travel * (index as f32 + 0.5) / steps
        };
        canvas.hit(*action, [left, b[1], right, b[3]])
    });
    canvas.capture_focus = capture_focus;
    result
}

/// The x range a slider thumb's centre moves over in `b`: inset by half the thumb at each end.
pub(crate) fn slider_travel(canvas: &Canvas<'_>, b: Bounds) -> [f32; 2] {
    let half = canvas.r(1.6).min((b[2] - b[0]) * 0.5);
    [b[0] + half, (b[2] - half).max(b[0] + half)]
}

/// Draws a slider rail filled up to `fraction` and its thumb in `state`; returns the thumb
/// bounds. `marks` are the fractions of the rail that get a tick; the caller owns input.
pub(crate) fn slider_face(
    canvas: &mut Canvas<'_>,
    b: Bounds,
    fraction: f32,
    marks: &[f32],
    state: Interaction,
    enabled: bool,
) -> Result<Bounds, PaintError> {
    let [start, end] = slider_travel(canvas, b);
    let half = start - b[0];
    let travel = end - start;
    let centre = start + fraction * travel;
    let middle = (b[1] + b[3]) * 0.5;
    let rail = [b[0], middle - canvas.r(0.6), b[2], middle + canvas.r(0.6)];
    canvas.fill(rail, if enabled { theme::BORDER } else { RAIL_OFF })?;
    let edge = canvas.r(EDGE);
    let inner = [
        rail[0] + edge,
        rail[1] + edge,
        rail[2] - edge,
        rail[3] - edge,
    ];
    canvas.fill(
        inner,
        if enabled {
            RAIL_OFF
        } else {
            theme::DISABLED.fill
        },
    )?;
    canvas.specular(inner, [255, 255, 255, 51], [255, 255, 255, 26])?;
    let end = (rail[0] + (rail[2] - rail[0]) * fraction).min(inner[2]);
    if end > inner[0] {
        canvas.fill(
            [inner[0], inner[1], end, inner[3]],
            if enabled {
                theme::PRIMARY_ROLE.fill
            } else {
                theme::DISABLED.fill
            },
        )?;
        canvas.fill(
            [inner[0], inner[1], end, inner[1] + edge],
            [255, 255, 255, 51],
        )?;
        canvas.fill(
            [inner[0], inner[3] - edge, end, inner[3]],
            [255, 255, 255, 26],
        )?;
        canvas.fill(
            [
                inner[0],
                inner[1] + edge,
                (inner[0] + edge).min(end),
                inner[3],
            ],
            [255, 255, 255, 51],
        )?;
        if end == inner[2] {
            canvas.fill(
                [end - edge, inner[1], end, inner[3] - edge],
                [255, 255, 255, 26],
            )?;
        }
    }
    for mark in marks {
        let x = start + travel * mark;
        canvas.fill(
            [x, rail[1], x + edge, rail[3]],
            if enabled { theme::BORDER } else { RAIL_OFF },
        )?;
    }
    let thumb_bounds = [centre - half, b[1], centre + half, b[3]];
    thumb(canvas, thumb_bounds, state, enabled, true)?;
    Ok(thumb_bounds)
}

#[cfg(test)]
mod tests;

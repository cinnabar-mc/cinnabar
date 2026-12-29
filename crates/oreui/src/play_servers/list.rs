//! Group headers retain visibility and order preferences independently of the picked server.

use super::super::icons::{self, Icon};
use super::super::motion::{Feedback, Kind, mix, opacity};
use super::super::theme::TEXT_DIMMEST;
use super::super::widgets::Interaction;
use crate::images::CHEVRON_DOWN_IMAGE;
use launcher::menu::server_list::{SectionStep, ServerGroup, ServerListAction, ServerRow};
use {
    super::*,
    launcher::menu::{MenuAction, MenuView},
    ui::IconRef,
};

pub(super) fn draw(
    canvas: &mut Canvas<'_>,
    view: &MenuView,
    span: [f32; 2],
    viewport: [f32; 2],
    mut y: f32,
    selected: Option<ServerRow>,
    images: &HashMap<String, IconRef>,
) -> Result<f32, PaintError> {
    let listed = view
        .server_rows()
        .listed_groups(view.settings_options.server_list());
    let groups: Vec<_> = listed
        .iter()
        .map(|&group| (group, entries(view, group)))
        .collect();
    if let Some(transitions) = canvas.transitions.as_deref_mut() {
        transitions
            .server_list
            .begin_layout([span[0], viewport[0], span[1], viewport[1]]);
    }
    for (group, entries) in &groups {
        let collapsed = view.settings_options.server_list().collapsed(*group);
        let header_bounds = [
            span[0],
            y + canvas.r(GROUP_HEADER_INSET),
            span[1],
            y + canvas.r(GROUP_HEADER_HEIGHT),
        ];
        let progress = header(
            canvas,
            view,
            (*group, entries.len()),
            &listed,
            [span[0], y, span[1], y + canvas.r(GROUP_HEADER_HEIGHT)],
        )?;
        y += canvas.r(GROUP_HEADER_HEIGHT);
        let total: f32 = entries
            .iter()
            .map(|&row| row_height(canvas, view, row, images))
            .sum();
        let bottom = y + total * progress;
        let clip_top = y.max(viewport[0]);
        let clip_bottom = bottom.min(viewport[1]);
        let visible = progress > 0.0 && clip_bottom > clip_top;
        // Rows scrolled out of an open group keep their place in the focus
        // order, so keyboard focus reaches and reveals them instead of skipping ahead.
        let focus_hidden = !collapsed;
        if visible || focus_hidden {
            let clip = if visible {
                Some(canvas.begin_clip([span[0], clip_top, span[1], clip_bottom])?)
            } else {
                None
            };
            let alpha = canvas.alpha;
            canvas.alpha *= progress;
            let first_hit = canvas.hits.len();
            let first_focus = canvas.focus_targets.len();
            let first_focus_hit = canvas.focus_hits.len();
            let mut row_top = y;
            for &row in entries {
                let height = row_height(canvas, view, row, images);
                let bounds = [span[0], row_top, span[1], row_top + height];
                if visible && row_top + height > clip_top && row_top < clip_bottom {
                    entry(canvas, view, row, bounds, selected, images)?;
                } else if focus_hidden {
                    for (action, area) in targets(canvas, row, bounds) {
                        canvas.focus_target(action, area)?;
                    }
                }
                row_top += height;
            }
            if collapsed {
                canvas.hits.truncate(first_hit);
                canvas.focus_targets.truncate(first_focus);
                canvas.focus_hits.truncate(first_focus_hit);
            }
            canvas.alpha = alpha;
            if let Some(clip) = clip {
                canvas.end_clip(clip);
            }
        }
        let grip = grip_target(canvas, header_bounds);
        if let Some(transitions) = canvas.transitions.as_deref_mut() {
            transitions
                .server_list
                .section(*group, header_bounds, grip, bottom);
        }
        y = bottom;
    }
    if let Some(preview) = canvas
        .transitions
        .as_deref()
        .and_then(|t| t.server_list.preview())
    {
        if let Some(marker) = preview.marker {
            canvas.fill(
                [
                    span[0],
                    marker - canvas.r(0.1),
                    span[1],
                    marker + canvas.r(0.1),
                ],
                TEXT_DIMMER,
            )?;
        }
        let count = groups
            .iter()
            .find(|(group, _)| *group == preview.group)
            .map_or(0, |(_, entries)| entries.len());
        let b = preview.bounds;
        canvas.fill(
            [
                b[0] + canvas.r(0.2),
                b[1] + canvas.r(0.4),
                b[2],
                b[3] + canvas.r(0.4),
            ],
            [0, 0, 0, 90],
        )?;
        canvas.fill(b, NEUTRAL80.hovered)?;
        canvas.frame(b, super::super::theme::EDGE, super::super::theme::BORDER)?;
        let expanded =
            u8::from(!view.settings_options.server_list().collapsed(preview.group)) as f32;
        header_label(canvas, preview.group, count, b, expanded, 1.0, None)?;
    }
    Ok(y)
}

fn entries(view: &MenuView, group: ServerGroup) -> Vec<ServerRow> {
    let mut rows: Vec<_> = view.server_rows().group(group).collect();
    rows.sort_by_key(|&row| !pinned(view, row));
    rows
}

fn pinned(view: &MenuView, row: ServerRow) -> bool {
    match view.server_rows().catalog_server(row) {
        Some(server) => view
            .settings_options
            .server_list()
            .catalog_pinned(&server.address),
        None => view.servers[row.index].favorite,
    }
}

fn row_height(
    canvas: &Canvas<'_>,
    view: &MenuView,
    row: ServerRow,
    images: &HashMap<String, IconRef>,
) -> f32 {
    let tall = view.server_rows().catalog_server(row).is_none_or(|server| {
        images.contains_key(&server.image_path) || !server_caption(view, server).is_empty()
    });
    canvas.r(if tall { 6.0 } else { 4.0 })
}

/// Width of a row's pin and of the area at a header's grip that starts a touch drag.
const TOOL_WIDTH: f32 = 4.4;

/// Keep selection and pinning separate even outside the scroll viewport.
fn targets(canvas: &Canvas<'_>, row: ServerRow, b: Bounds) -> [(MenuAction, Bounds); 2] {
    let right = b[2] - canvas.r(TOOL_WIDTH);
    [
        (MenuAction::SelectServer(row), [b[0], b[1], right, b[3]]),
        (MenuAction::ToggleServerPin(row), [right, b[1], b[2], b[3]]),
    ]
}

pub(super) fn entry(
    canvas: &mut Canvas<'_>,
    view: &MenuView,
    row: ServerRow,
    b: Bounds,
    selected: Option<ServerRow>,
    images: &HashMap<String, IconRef>,
) -> Result<(), PaintError> {
    let [(action, area), (pin, slot)] = targets(canvas, row, b);
    canvas.hit(action, area)?;
    canvas.hit(pin, slot)?;
    let right = area[2];
    server_row(canvas, view, b, selected == Some(row), action)?;
    let state = Interaction::of(view, Some(action));
    let pin = canvas.interaction(view, Some(pin));
    let pinned = pinned(view, row);
    if pinned || view.touch_input || state.hovered || state.focused || pin.hovered || pin.focused {
        let (icon, color) = if pinned {
            (Icon::Pinned, super::super::theme::SUCCESS_TINT)
        } else {
            (Icon::Pin, TEXT_DIMMEST)
        };
        icons::draw_centred(canvas, icon, slot, if pin.hovered { TEXT } else { color })?;
    }
    if pin.focused {
        canvas.frame(
            slot,
            super::super::theme::EDGE,
            super::super::theme::OUTLINE,
        )?;
    }
    let featured_caption;
    let (name, caption, avatar) = if let Some(server) = view.server_rows().catalog_server(row) {
        featured_caption = server_caption(view, server);
        (
            &server.name,
            featured_caption.as_str(),
            Some(server.image_path.as_str()),
        )
    } else {
        let server = &view.servers[row.index];
        let caption = view
            .feeds
            .pings
            .get(&server.address)
            .filter(|p| !p.motd.is_empty())
            .map_or(server.address.as_str(), |p| p.motd.as_str());
        (&server.name, caption, saved_avatar(view, row.index))
    };
    let mut text_left = b[0] + canvas.r(1.6);
    if let Some(avatar) = avatar.and_then(|path| images.get(path)) {
        let side = 40.0 * super::super::icons::native_scale(canvas);
        let top = (b[1] + b[3] - side) * 0.5;
        let avatar_bounds = [text_left, top, text_left + side, top + side];
        canvas.icon_ref(*avatar, avatar_bounds)?;
        canvas.frame(
            avatar_bounds,
            super::super::theme::EDGE,
            super::super::theme::BORDER,
        )?;
        if let Some(frame) = canvas
            .transitions
            .as_deref()
            .and_then(|t| t.server_icon_frame(row))
        {
            canvas.sprite_frame(
                crate::images::SETTINGS_ICON_HIGHLIGHT_IMAGE,
                avatar_bounds,
                [255; 4],
                frame,
                super::super::transitions::ICON_HIGHLIGHT_FRAMES,
            )?;
        }
        text_left = avatar_bounds[2] + canvas.r(0.8);
    }
    let badge = view.server_rows().badge(row);
    let text = [text_left, b[1], right, b[3]];
    server_text(canvas, text, name, caption, badge.as_deref())
}

fn header(
    canvas: &mut Canvas<'_>,
    view: &MenuView,
    (group, count): (ServerGroup, usize),
    listed: &[ServerGroup],
    b: Bounds,
) -> Result<f32, PaintError> {
    let action = MenuAction::ServerList(ServerListAction::Toggle(group));
    let state = canvas.interaction(view, Some(action));
    let expanded = !view.settings_options.server_list().collapsed(group);
    let motion = canvas.feedback(state, true, expanded, Kind::Disclosure);
    let row = [b[0], b[1] + canvas.r(GROUP_HEADER_INSET), b[2], b[3]];
    let alpha = canvas.alpha;
    if canvas
        .transitions
        .as_deref()
        .and_then(|t| t.server_list.dragged_group())
        == Some(group)
    {
        canvas.alpha *= 0.35;
    }
    super::super::sidebar::transparent_background(
        canvas,
        row,
        Feedback {
            selected: 0.0,
            ..motion
        },
    )?;
    if motion.focus > 0.0 {
        canvas.frame(
            row,
            super::super::theme::EDGE,
            opacity(super::super::theme::OUTLINE, motion.focus),
        )?;
    }
    // Moving with the keys needs a visible control; the grip stands in until focus arrives.
    let steps = [SectionStep::Up, SectionStep::Down].map(|step| {
        let action = MenuAction::StepServerGroup(group, step);
        let focused = Interaction::of(view, Some(action)).focused;
        (action, step.action(group, listed).is_some(), focused)
    });
    let stepping =
        listed.len() > 1 && (state.focused || steps.iter().any(|(_, _, focused)| *focused));
    header_label(
        canvas,
        group,
        count,
        row,
        motion.selected,
        motion.hover,
        stepping.then_some(steps),
    )?;
    canvas.alpha = alpha;
    canvas.hit(action, row)?;
    for ((action, available, focused), slot) in steps.into_iter().zip(step_slots(canvas, row)) {
        // A step that reached the end of the list keeps focus instead of dropping it.
        if available || focused {
            canvas.focus_target(action, slot)?;
        }
    }
    divider(
        canvas,
        b[0],
        b[2],
        b[3] - canvas.r(super::super::theme::EDGE),
    )?;
    Ok(motion.selected)
}

/// The chevron and the grip beside it, for the header row `b`.
fn header_icons(canvas: &Canvas<'_>, b: Bounds) -> [Bounds; 2] {
    let side = canvas.r(1.2);
    let top = (b[1] + b[3] - side) * 0.5;
    let right = b[2] - canvas.r(1.6);
    let grip_right = right - side - canvas.r(0.8);
    [
        [right - side, top, right, top + side],
        [grip_right - side, top, grip_right, top + side],
    ]
}

/// Where a finger grabs the section of header `b`; elsewhere it scrolls or taps the header.
/// It ends halfway to the chevron, so its spare width lies to the left.
fn grip_target(canvas: &Canvas<'_>, b: Bounds) -> Bounds {
    let [chevron, grip] = header_icons(canvas, b);
    let right = (grip[2] + chevron[0]) * 0.5;
    [right - canvas.r(TOOL_WIDTH), b[1], right, b[3]]
}

/// The Move Up and Move Down slots, ending where the grip does.
fn step_slots(canvas: &Canvas<'_>, b: Bounds) -> [Bounds; 2] {
    let [_, grip] = header_icons(canvas, b);
    let width = canvas.r(2.4);
    let middle = grip[2] - width;
    [
        [middle - width, b[1], middle, b[3]],
        [middle, b[1], grip[2], b[3]],
    ]
}

/// Draws the header's name, chevron and either its grip or its `steps`, each with whether it
/// can move the section and whether it has focus.
fn header_label(
    canvas: &mut Canvas<'_>,
    group: ServerGroup,
    count: usize,
    b: Bounds,
    expanded: f32,
    hover: f32,
    steps: Option<[(MenuAction, bool, bool); 2]>,
) -> Result<(), PaintError> {
    let [icon, grip] = header_icons(canvas, b);
    let mut tools = grip[0];
    if let Some(steps) = steps {
        let slots = step_slots(canvas, b);
        tools = slots[0][0];
        for (((_, available, focused), slot), glyph) in steps
            .into_iter()
            .zip(slots)
            .zip([Icon::MoveUp, Icon::MoveDown])
        {
            let color = match (available, focused) {
                (false, _) => TEXT_DIMMEST,
                (true, false) => TEXT_DIMMER,
                (true, true) => TEXT,
            };
            icons::draw_centred(canvas, glyph, slot, color)?;
            if focused {
                canvas.frame(
                    slot,
                    super::super::theme::EDGE,
                    super::super::theme::OUTLINE,
                )?;
            }
        }
    } else {
        drag::handle(canvas, grip, mix(TEXT_DIMMEST, TEXT_DIMMER, hover))?;
    }
    canvas.text_line_vertically_centred(
        &format!("{} ({count})", group.label()),
        [b[0] + canvas.r(1.6), b[1], tools - canvas.r(0.8), b[3]],
        CAPTION,
        TEXT_DIMMER,
    )?;
    let angle = -std::f32::consts::FRAC_PI_2 * (1.0 - expanded);
    if !canvas.rotated_masked_sprite(CHEVRON_DOWN_IMAGE, icon, TEXT_DIMMER, angle)? {
        canvas.text_centred(
            if expanded > 0.5 { "⌄" } else { "›" },
            icon,
            CAPTION,
            TEXT_DIMMER,
            false,
        )?;
    }
    Ok(())
}

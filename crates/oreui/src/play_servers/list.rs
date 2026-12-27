//! Group headers retain visibility and order preferences independently of the picked server.

use super::super::icons::{self, Icon};
use super::super::motion::{Feedback, Kind, mix, opacity};
use super::super::theme::TEXT_DIMMEST;
use super::super::widgets::Interaction;
use crate::images::CHEVRON_DOWN_IMAGE;
use launcher::menu::server_list::{ServerGroup, ServerListAction};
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
    selected: Option<Selection>,
    images: &HashMap<String, IconRef>,
) -> Result<f32, PaintError> {
    let groups: Vec<_> = view
        .settings_options
        .server_list()
        .order()
        .into_iter()
        .map(|group| (group, entries(view, group)))
        .filter(|(_, entries)| !entries.is_empty())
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
            *group,
            entries.len(),
            [span[0], y, span[1], y + canvas.r(GROUP_HEADER_HEIGHT)],
        )?;
        y += canvas.r(GROUP_HEADER_HEIGHT);
        let total: f32 = entries
            .iter()
            .map(|&index| row_height(canvas, view, *group, index, images))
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
            for &index in entries {
                let height = row_height(canvas, view, *group, index, images);
                let bounds = [span[0], row_top, span[1], row_top + height];
                if visible && row_top + height > clip_top && row_top < clip_bottom {
                    entry(canvas, view, *group, index, bounds, selected, images)?;
                } else if focus_hidden {
                    for (action, area) in targets(canvas, *group, index, bounds) {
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
        if let Some(transitions) = canvas.transitions.as_deref_mut() {
            transitions
                .server_list
                .section(*group, header_bounds, bottom);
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
        header_label(canvas, preview.group, count, b, expanded, 1.0)?;
    }
    Ok(y)
}

fn entries(view: &MenuView, group: ServerGroup) -> Vec<usize> {
    let mut indices = match group {
        ServerGroup::Featured => group_entries(view, "featured"),
        ServerGroup::Creator => group_entries(view, "creator"),
        ServerGroup::Saved => (0..view.servers.len()).collect(),
    };
    indices.sort_by_key(|&index| !pinned(view, group, index));
    indices
}

fn pinned(view: &MenuView, group: ServerGroup, index: usize) -> bool {
    match group {
        ServerGroup::Saved => view.servers[index].favorite,
        ServerGroup::Featured | ServerGroup::Creator => view
            .settings_options
            .server_list()
            .catalog_pinned(&view.featured[index].address),
    }
}

fn row_height(
    canvas: &Canvas<'_>,
    view: &MenuView,
    group: ServerGroup,
    index: usize,
    images: &HashMap<String, IconRef>,
) -> f32 {
    let tall = group == ServerGroup::Saved || {
        let server = &view.featured[index];
        images.contains_key(&server.image_path) || !server_caption(view, server).is_empty()
    };
    canvas.r(if tall { 6.0 } else { 4.0 })
}

/// Keep selection and pinning separate even outside the scroll viewport.
fn targets(
    canvas: &Canvas<'_>,
    group: ServerGroup,
    index: usize,
    b: Bounds,
) -> [(MenuAction, Bounds); 2] {
    let (row, pin) = match group {
        ServerGroup::Saved => (
            MenuAction::SelectSaved(index),
            MenuAction::ToggleFavorite(index),
        ),
        ServerGroup::Featured | ServerGroup::Creator => (
            MenuAction::SelectFeatured(index),
            MenuAction::ToggleCatalogPin(index),
        ),
    };
    let right = b[2] - canvas.r(4.4);
    [
        (row, [b[0], b[1], right, b[3]]),
        (pin, [right, b[1], b[2], b[3]]),
    ]
}

fn entry(
    canvas: &mut Canvas<'_>,
    view: &MenuView,
    group: ServerGroup,
    index: usize,
    b: Bounds,
    selected: Option<Selection>,
    images: &HashMap<String, IconRef>,
) -> Result<(), PaintError> {
    let [(action, row), (pin, slot)] = targets(canvas, group, index, b);
    canvas.hit(action, row)?;
    canvas.hit(pin, slot)?;
    let right = row[2];
    let selection = match group {
        ServerGroup::Saved => Selection::Saved(index),
        ServerGroup::Featured | ServerGroup::Creator => Selection::Featured(index),
    };
    server_row(canvas, view, b, selected == Some(selection), action)?;
    let row = Interaction::of(view, Some(action));
    let pin = canvas.interaction(view, Some(pin));
    let pinned = pinned(view, group, index);
    if pinned || view.touch_input || row.hovered || row.focused || pin.hovered || pin.focused {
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
    let (name, caption, avatar) = if group == ServerGroup::Saved {
        let server = &view.servers[index];
        let caption = view
            .feeds
            .pings
            .get(&server.address)
            .filter(|p| !p.motd.is_empty())
            .map_or(server.address.as_str(), |p| p.motd.as_str());
        (&server.name, caption, saved_avatar(view, index))
    } else {
        let server = &view.featured[index];
        featured_caption = server_caption(view, server);
        (
            &server.name,
            featured_caption.as_str(),
            Some(server.image_path.as_str()),
        )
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
            .and_then(|t| t.server_icon_frame(selection))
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
    server_text(canvas, [text_left, b[1], right, b[3]], name, caption)
}

fn header(
    canvas: &mut Canvas<'_>,
    view: &MenuView,
    group: ServerGroup,
    count: usize,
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
    header_label(canvas, group, count, row, motion.selected, motion.hover)?;
    canvas.alpha = alpha;
    canvas.hit(action, row)?;
    divider(
        canvas,
        b[0],
        b[2],
        b[3] - canvas.r(super::super::theme::EDGE),
    )?;
    Ok(motion.selected)
}

fn header_label(
    canvas: &mut Canvas<'_>,
    group: ServerGroup,
    count: usize,
    b: Bounds,
    expanded: f32,
    hover: f32,
) -> Result<(), PaintError> {
    let pad = canvas.r(1.6);
    let side = canvas.r(1.2);
    let top = (b[1] + b[3] - side) * 0.5;
    let icon = [b[2] - pad - side, top, b[2] - pad, top + side];
    let grip_right = icon[0] - canvas.r(0.8);
    let grip = [grip_right - side, top, grip_right, top + side];
    drag::handle(canvas, grip, mix(TEXT_DIMMEST, TEXT_DIMMER, hover))?;
    canvas.text_line_vertically_centred(
        &format!("{} ({count})", group.label()),
        [b[0] + pad, b[1], grip[0] - canvas.r(0.8), b[3]],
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

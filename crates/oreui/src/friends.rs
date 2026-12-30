//! Cinnabar Social brings together joinable friend worlds and session invitations.

use super::grid::space;
use super::icons::{self, Icon};
use super::paint::Canvas;
use super::theme::{BODY, CAPTION, HEADER5, SPACE, TEXT, TEXT_DIMMER};
use super::widgets::{Variant, button, panel, screen_overlay};
use launcher::menu::auth::AuthState;
use launcher::menu::invite;
use launcher::menu::{MenuAction, MenuField, MenuView};
use ui_engine::engine::screen::PaintError;

const DRAWER_WIDTH: f32 = 42.4;
const SEARCH_HEIGHT: f32 = 4.4;
const FRIEND_HEIGHT: f32 = 6.4;

#[cfg(test)]
mod tests;

/// Fits the drawer's fixed chrome while retaining a visible portion of its first row.
pub(super) fn draw(
    canvas: &mut Canvas<'_>,
    view: &MenuView,
    size: [f32; 2],
) -> Result<(), PaintError> {
    let minimum = SEARCH_HEIGHT * 3.0 + SPACE[2] * 4.0 + FRIEND_HEIGHT * 0.5;
    let scale = (size[1] / canvas.r(minimum))
        .min(size[0] / canvas.r(27.0))
        .min(1.0);
    canvas.with_scale(scale, |canvas| draw_fitted(canvas, view, size))
}

/// Paints scaled navigation and a bounded friends viewport with matching pointer targets.
fn draw_fitted(canvas: &mut Canvas<'_>, view: &MenuView, size: [f32; 2]) -> Result<(), PaintError> {
    let [width, height] = size;
    screen_overlay(canvas, size)?;
    let drawer_width = canvas.r(DRAWER_WIDTH).min(width);
    let drawer = [width - drawer_width, 0.0, width, height];
    panel(canvas, drawer)?;
    let pad = space(canvas, 2);
    let left = drawer[0] + pad;
    let right = drawer[2] - pad;
    let top = pad;

    let close_width = canvas.r(4.8);
    let field_bottom = top + canvas.r(SEARCH_HEIGHT);
    let heading_width = right - close_width - pad - left;
    canvas.text_line(
        "Cinnabar Social",
        [left, top + canvas.r(0.7)],
        heading_width,
        HEADER5,
        TEXT,
    )?;
    let glyph = canvas.r(0.2);
    button(
        canvas,
        view,
        [right - close_width, top, right, field_bottom],
        Variant::Neutral,
        "",
        Some(MenuAction::AddBack),
    )?;
    let [cross_w, cross_h] = Icon::Cross.texels();
    icons::draw(
        canvas,
        Icon::Cross,
        [
            right - close_width * 0.5 - cross_w as f32 * glyph * 0.5,
            top + (canvas.r(4.0) - cross_h as f32 * glyph) * 0.5,
        ],
        TEXT,
    )?;

    let tools = field_bottom + pad;
    let half = (left + right) * 0.5;
    button(
        canvas,
        view,
        [
            left,
            tools,
            if view.hosting {
                half - pad * 0.5
            } else {
                right
            },
            tools + canvas.r(4.4),
        ],
        Variant::Neutral,
        "Discord privacy",
        Some(MenuAction::SocialSettings),
    )?;
    if view.hosting {
        button(
            canvas,
            view,
            [half + pad * 0.5, tools, right, tools + canvas.r(4.4)],
            Variant::Secondary,
            "Invite friends",
            Some(MenuAction::Invite(invite::Action::Open)),
        )?;
    }
    let search_top = tools + canvas.r(4.4) + pad;
    let field = [
        left,
        search_top,
        right,
        search_top + canvas.r(SEARCH_HEIGHT),
    ];
    super::widgets::search_field(
        canvas,
        view,
        field,
        &view.friend_query,
        "Find a friend or world",
        view.field == Some(MenuField::FriendQuery),
        Some(MenuAction::SearchFriends),
    )?;
    // Header controls share the list's column but must not scroll it on focus.
    canvas
        .landmarks
        .pin(canvas.focus_hits.iter().map(|(action, _)| *action));
    let mut y = field[3] + pad;
    let mut worlds = view.joinable_friend_worlds().peekable();
    if worlds.peek().is_none() {
        canvas.text(
            if view.auth_state != AuthState::Authenticated {
                "Sign in to see Xbox friends' worlds."
            } else if view.friend_query.trim().is_empty() {
                "Friends' joinable worlds will appear here."
            } else {
                "No matching friend or world."
            },
            [left, y],
            right - left,
            CAPTION,
            TEXT_DIMMER,
            false,
        )?;
        return Ok(());
    }
    let list_top = y;
    let scroll = canvas.begin_scroll("friends_list", [left, list_top, right, height - pad])?;
    y -= scroll.offset;
    let row_height = canvas.r(FRIEND_HEIGHT);
    for (xuid, friend) in worlds {
        let action = MenuAction::JoinSocialFriend(xuid);
        let join = [
            right - canvas.r(7.6),
            y + canvas.r(1.0),
            right - pad,
            y + row_height - canvas.r(1.0),
        ];
        if y + row_height < list_top || y > height - pad {
            canvas.focus_target(action, join)?;
            y += row_height + space(canvas, 1);
            continue;
        }
        let bounds = [left, y, right, y + row_height];
        panel(canvas, bounds)?;
        button(canvas, view, join, Variant::Secondary, "Join", Some(action))?;
        let inner = canvas.r(1.6);
        let text_width = join[0] - bounds[0] - inner * 2.0;
        canvas.text_line(
            &friend.gamertag,
            [bounds[0] + inner, y + canvas.r(1.0)],
            text_width,
            BODY,
            TEXT,
        )?;
        let detail = if friend.members.is_empty() {
            friend.world_name.clone()
        } else {
            format!("{} · {}", friend.world_name, friend.members)
        };
        canvas.text_line(
            &detail,
            [bounds[0] + inner, y + canvas.r(3.4)],
            text_width,
            CAPTION,
            TEXT_DIMMER,
        )?;
        y += row_height + space(canvas, 1);
    }
    let content = y + scroll.offset - list_top;
    canvas.end_scroll(scroll, content)
}

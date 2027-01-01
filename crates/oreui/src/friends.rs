//! Cinnabar Social brings together world invites, joinable friend worlds, the account's Xbox friends
//! and session invitations.

use super::grid::space;
use super::icons::{self, Icon};
use super::motion::{Kind, opacity};
use super::paint::{Bounds, Canvas};
use super::play_realms::PRIMARY_TINT;
use super::theme::{
    BODY, BORDER, CAPTION, EDGE, HEADER5, NEUTRAL80, NEUTRAL100, OUTLINE, SPACE, TEXT, TEXT_DIMMER,
    TEXT_DIMMEST,
};
use super::widgets::{Variant, button, panel, screen_overlay};
use launcher::menu::auth::AuthState;
use launcher::menu::invite::{self, Friend, Section};
use launcher::menu::social::{FeedStatus, WorldInvite};
use launcher::menu::{MenuAction, MenuField, MenuFriendCard, MenuView};
use ui_engine::engine::screen::PaintError;

const DRAWER_WIDTH: f32 = 42.4;
const SEARCH_HEIGHT: f32 = 4.4;
const HEADING_HEIGHT: f32 = 2.8;
const FRIEND_HEIGHT: f32 = 6.4;
const PERSON_HEIGHT: f32 = 4.8;

#[cfg(test)]
mod tests;

/// The label of a button that opens Social, counting the worlds it offers to join.
pub(super) fn entry_label(view: &MenuView, name: &str) -> String {
    match view.social_count() {
        0 => name.to_owned(),
        count => format!("{name} ({count})"),
    }
}

/// Fits the drawer's fixed chrome while retaining a visible portion of its first row.
pub(super) fn draw(
    canvas: &mut Canvas<'_>,
    view: &MenuView,
    size: [f32; 2],
) -> Result<(), PaintError> {
    let minimum = SEARCH_HEIGHT * 3.0 + SPACE[2] * 4.0 + HEADING_HEIGHT + FRIEND_HEIGHT * 0.5;
    let scale = (size[1] / canvas.r(minimum))
        .min(size[0] / canvas.r(27.0))
        .min(1.0);
    canvas.with_scale(scale, |canvas| draw_fitted(canvas, view, size))
}

/// Paints scaled navigation above one viewport that scrolls every list together.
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
    let top = field[3] + pad;
    if view.auth_state != AuthState::Authenticated {
        canvas.text(
            "Sign in to see Xbox friends and their worlds.",
            [left, top],
            right - left,
            CAPTION,
            TEXT_DIMMER,
            false,
        )?;
        return Ok(());
    }
    let viewport = [left, top, right, height - pad];
    let scroll = canvas.begin_scroll("friends_list", viewport)?;
    let mut list = List {
        viewport,
        y: top - scroll.offset,
    };
    lists(canvas, view, &mut list)?;
    let content = list.y + scroll.offset - top;
    canvas.end_scroll(scroll, content)
}

/// Where the next row goes in the scrolled viewport.
struct List {
    viewport: Bounds,
    y: f32,
}

impl List {
    /// The next row's bounds, and whether any of it shows.
    fn row(&mut self, canvas: &Canvas<'_>, height: f32) -> (Bounds, bool) {
        let [left, top, right, bottom] = self.viewport;
        let bounds = [left, self.y, right, self.y + canvas.r(height)];
        self.y = bounds[3] + space(canvas, 1);
        (bounds, bounds[3] >= top && bounds[1] <= bottom)
    }

    fn heading(
        &mut self,
        canvas: &mut Canvas<'_>,
        name: &str,
        count: usize,
    ) -> Result<(), PaintError> {
        let [left, top, right, _] = self.viewport;
        let height = canvas.r(HEADING_HEIGHT);
        if self.y + height >= top {
            canvas.text_line(
                &format!("{name} ({count})"),
                [left, self.y + canvas.r(0.4)],
                right - left,
                CAPTION,
                TEXT_DIMMER,
            )?;
        }
        self.y += height;
        Ok(())
    }

    fn note(&mut self, canvas: &mut Canvas<'_>, text: &str) -> Result<(), PaintError> {
        let [left, _, right, _] = self.viewport;
        let at = [left, self.y + canvas.r(0.4)];
        let height = canvas.text(text, at, right - left, CAPTION, TEXT_DIMMER, false)?;
        self.y = at[1] + height + space(canvas, 2);
        Ok(())
    }

    /// A failed request's notice, above whatever the lists still hold.
    fn warning(&mut self, canvas: &mut Canvas<'_>, text: &str) -> Result<(), PaintError> {
        let [left, _, right, _] = self.viewport;
        let pad = canvas.r(1.2);
        let icon = canvas.r(Icon::Warning.texels()[0] as f32 * EDGE);
        let text_left = left + pad * 2.0 + icon;
        let width = right - pad - text_left;
        let height = canvas.measure_height(text, width, CAPTION)?;
        let bounds = [left, self.y, right, self.y + height + pad * 2.0];
        canvas.fill(bounds, NEUTRAL100)?;
        canvas.frame(bounds, EDGE, BORDER)?;
        icons::draw_centred(
            canvas,
            Icon::Warning,
            [left + pad, bounds[1], left + pad + icon, bounds[3]],
            TEXT_DIMMER,
        )?;
        let at = [text_left, bounds[1] + pad];
        canvas.text(text, at, width, CAPTION, TEXT_DIMMER, false)?;
        self.y = bounds[3] + space(canvas, 2);
        Ok(())
    }
}

/// Draws what loaded: world invites, joinable worlds, then online and offline friends, under any
/// failure notice.
fn lists(canvas: &mut Canvas<'_>, view: &MenuView, list: &mut List) -> Result<(), PaintError> {
    let social = &view.social;
    let failed = |status| status == FeedStatus::Failed;
    let (worlds_kept, people_kept) = (!view.friends.is_empty(), !social.people.is_empty());
    let missing = match (failed(social.worlds_status), failed(social.people_status)) {
        (true, true) => Some((
            worlds_kept || people_kept,
            "your Xbox friends or their worlds",
        )),
        (true, false) => Some((worlds_kept, "friends' worlds")),
        (false, true) => Some((people_kept, "your Xbox friends")),
        (false, false) => None,
    };
    if let Some((kept, what)) = missing {
        let verb = if kept { "refresh" } else { "load" };
        list.warning(canvas, &format!("Couldn't {verb} {what}."))?;
    }
    let invites: Vec<_> = view.pending_world_invites().collect();
    if !invites.is_empty() {
        list.heading(canvas, "World invites", invites.len())?;
    }
    for invite in &invites {
        invite_row(canvas, view, list, invite)?;
    }
    let worlds: Vec<_> = view.joinable_friend_worlds().collect();
    if !worlds.is_empty() {
        if !invites.is_empty() {
            list.y += space(canvas, 1);
        }
        list.heading(canvas, "Joinable worlds", worlds.len())?;
    }
    for (xuid, world) in &worlds {
        world_row(canvas, view, list, *xuid, world)?;
    }
    let mut empty = invites.is_empty() && worlds.is_empty();
    let people_loading = social.people_status == FeedStatus::Loading;
    let worlds_loading = social.worlds_status == FeedStatus::Loading;
    if worlds.is_empty() && worlds_loading && !people_loading {
        list.note(canvas, "Looking for friends' worlds...")?;
    }
    for (section, name) in [(Section::Online, "Online"), (Section::Offline, "Offline")] {
        let people: Vec<_> = view.social_people(section).collect();
        if people.is_empty() {
            continue;
        }
        if !empty {
            list.y += space(canvas, 1);
        }
        empty = false;
        list.heading(canvas, name, people.len())?;
        for (xuid, friend) in people {
            person_row(canvas, view, list, xuid, friend)?;
        }
    }
    if people_loading {
        return list.note(canvas, "Loading your Xbox friends...");
    }
    if !empty || worlds_loading {
        return Ok(());
    }
    if !view.friend_query.trim().is_empty() {
        list.note(canvas, "No matching friend or world.")
    } else if (social.worlds_status, social.people_status) == (FeedStatus::Ready, FeedStatus::Ready)
    {
        list.note(
            canvas,
            "No Xbox friends yet. Friends you add on Xbox will appear here.",
        )
    } else {
        // The notice above already says what is missing.
        Ok(())
    }
}

/// An invite's row; Xbox names only its sender, so the world is unknown until joined.
fn invite_row(
    canvas: &mut Canvas<'_>,
    view: &MenuView,
    list: &mut List,
    invite: &WorldInvite,
) -> Result<(), PaintError> {
    let (bounds, shown) = list.row(canvas, FRIEND_HEIGHT);
    let [left, top, right, bottom] = bounds;
    let [button_top, button_bottom] = [top + canvas.r(1.0), bottom - canvas.r(1.0)];
    let dismiss_right = right - space(canvas, 2);
    let dismiss_left = dismiss_right - canvas.r(8.0);
    let join_right = dismiss_left - space(canvas, 1);
    let join_left = join_right - canvas.r(6.0);
    let join = [join_left, button_top, join_right, button_bottom];
    let dismiss = [dismiss_left, button_top, dismiss_right, button_bottom];
    let join_action = MenuAction::JoinWorldInvite(invite.id);
    let dismiss_action = MenuAction::DismissWorldInvite(invite.id);
    if !shown {
        canvas.focus_target(join_action, join)?;
        return canvas.focus_target(dismiss_action, dismiss);
    }
    panel(canvas, bounds)?;
    button(
        canvas,
        view,
        join,
        Variant::Secondary,
        "Join",
        Some(join_action),
    )?;
    button(
        canvas,
        view,
        dismiss,
        Variant::Neutral,
        "Dismiss",
        Some(dismiss_action),
    )?;
    portrait_and_lines(
        canvas,
        [left, top, join_left, bottom],
        view.social.picture(&invite.xuid),
        &invite.gamertag,
        "Invited you to play",
    )
}

/// Draws a row's gamerpic with a name over one detail line, all left of its buttons.
fn portrait_and_lines(
    canvas: &mut Canvas<'_>,
    [left, top, right, bottom]: Bounds,
    picture: &str,
    name: &str,
    detail: &str,
) -> Result<(), PaintError> {
    let inner = canvas.r(1.2);
    let text_left = portrait(canvas, [left + inner, top, bottom], 4.0, picture)? + inner;
    let width = right - text_left - inner;
    canvas.text_line(name, [text_left, top + canvas.r(1.0)], width, BODY, TEXT)?;
    canvas.text_line(
        detail,
        [text_left, top + canvas.r(3.4)],
        width,
        CAPTION,
        TEXT_DIMMER,
    )?;
    Ok(())
}

fn world_row(
    canvas: &mut Canvas<'_>,
    view: &MenuView,
    list: &mut List,
    xuid: u64,
    world: &MenuFriendCard,
) -> Result<(), PaintError> {
    let (bounds, shown) = list.row(canvas, FRIEND_HEIGHT);
    let [left, top, right, bottom] = bounds;
    let action = MenuAction::JoinSocialFriend(xuid);
    let join = [
        right - canvas.r(7.6),
        top + canvas.r(1.0),
        right - space(canvas, 2),
        bottom - canvas.r(1.0),
    ];
    if !shown {
        return canvas.focus_target(action, join);
    }
    panel(canvas, bounds)?;
    button(canvas, view, join, Variant::Secondary, "Join", Some(action))?;
    let detail = if world.members.is_empty() {
        world.world_name.clone()
    } else {
        format!("{} · {}", world.world_name, world.members)
    };
    portrait_and_lines(
        canvas,
        [left, top, join[0], bottom],
        view.social.picture(&world.xuid),
        &world.gamertag,
        &detail,
    )
}

/// A friend's row takes keyboard focus only so that the list scrolls to it.
fn person_row(
    canvas: &mut Canvas<'_>,
    view: &MenuView,
    list: &mut List,
    xuid: u64,
    friend: &Friend,
) -> Result<(), PaintError> {
    let (bounds, shown) = list.row(canvas, PERSON_HEIGHT);
    let action = MenuAction::SocialFriend(xuid);
    canvas.focus_target(action, bounds)?;
    if !shown {
        return Ok(());
    }
    let [left, top, right, bottom] = bounds;
    panel(canvas, bounds)?;
    let state = canvas.interaction(view, Some(action));
    let focus = canvas.feedback(state, true, false, Kind::Surface).focus;
    if focus > 0.0 {
        canvas.frame(bounds, EDGE, opacity(OUTLINE, focus))?;
    }
    let inner = canvas.r(1.2);
    let picture_right = portrait(
        canvas,
        [left + inner, top, bottom],
        2.8,
        &friend.picture_path,
    )?;
    if friend.online {
        let side = canvas.r(0.8);
        let edge = canvas.r(EDGE);
        let picture_bottom = (top + bottom + canvas.r(2.8)) * 0.5;
        let dot = [
            picture_right - side + edge,
            picture_bottom - side + edge,
            picture_right + edge,
            picture_bottom + edge,
        ];
        canvas.fill(
            [dot[0] - edge, dot[1] - edge, dot[2] + edge, dot[3] + edge],
            NEUTRAL80.fill,
        )?;
        canvas.fill(dot, PRIMARY_TINT)?;
    }
    let color = if friend.online { TEXT } else { TEXT_DIMMEST };
    canvas.text_line_vertically_centred(
        &friend.gamertag,
        [picture_right + inner, top, right - inner, bottom],
        BODY,
        color,
    )
}

/// Draws a square gamerpic of `side` rem, or a silhouette while it is missing; returns its right
/// edge.
fn portrait(
    canvas: &mut Canvas<'_>,
    [left, top, bottom]: [f32; 3],
    side: f32,
    picture: &str,
) -> Result<f32, PaintError> {
    let side = canvas.r(side);
    let y = (top + bottom - side) * 0.5;
    let bounds = [left, y, left + side, y + side];
    match canvas.artwork.and_then(|artwork| artwork.get(picture)) {
        Some(picture) => canvas.icon_ref(*picture, bounds)?,
        None => {
            canvas.fill(bounds, NEUTRAL100)?;
            icons::draw_centred(canvas, Icon::Player, bounds, TEXT_DIMMEST)?;
        }
    }
    Ok(bounds[2])
}

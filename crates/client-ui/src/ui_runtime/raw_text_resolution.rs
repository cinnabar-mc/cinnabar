//! Rawtext resolution against retained authoritative identity: score-owner
//! display names, the known player list, the pinned localization catalog,
//! and the local reader. Split from the runtime root to honor the
//! production line budget.

use std::{cell::Cell, sync::Arc};

use super::UiRuntime;

/// Local pose feeds can add or replace a profile without a server player-list marker.
#[derive(Clone, Debug)]
pub(super) struct RosterMarker {
    stream: u64,
    sequence: Option<u64>,
    local: Option<([u8; 16], protocol::PlayerSkin)>,
}

impl UiRuntime {
    /// Replaces the identities used by rawtext resolution outside the world stream.
    pub fn refresh_raw_text_identities(
        &mut self,
        resolve_owner_name: impl FnMut(i64) -> Option<Arc<str>>,
        known_player_names: Vec<Arc<str>>,
    ) -> bool {
        let changed = self.refresh_score_owner_names(resolve_owner_name)
            || self.session.known_player_names != known_player_names;
        self.session.roster_marker = None;
        self.session.known_player_names = known_player_names;
        changed
    }

    /// Score membership follows the scoreboard revision, but an actor can appear or rename independently.
    fn refresh_score_owner_names(
        &mut self,
        mut resolve: impl FnMut(i64) -> Option<Arc<str>>,
    ) -> bool {
        let session = &mut self.session;
        let (revision, ids) = &mut session.score_owner_ids;
        let names = &mut session.score_owner_names;
        let mut changed = false;
        if *revision != session.scoreboards.revision() {
            *revision = session.scoreboards.revision();
            *ids = session.scoreboards.score_owner_ids();
            let before = names.len();
            names.retain(|id, _| ids.contains(id));
            changed = names.len() != before;
        }
        for &id in ids.iter() {
            let name = resolve(id);
            if names.get(&id) != name.as_ref() {
                changed = true;
                if let Some(name) = name {
                    names.insert(id, name);
                } else {
                    names.remove(&id);
                }
            }
        }
        changed
    }

    /// Refreshes rawtext and Tab from the latest committed roster, including retried controls.
    pub fn refresh_committed_identities(
        &mut self,
        stream: u64,
        sequence: Option<u64>,
        authority: &client_world::WorldAuthority,
    ) -> bool {
        let scores = self.refresh_score_owner_names(|id| authority.actor_display_name(id));
        let session = &mut self.session;
        let previous = session
            .roster_marker
            .as_ref()
            .filter(|marker| marker.stream == stream);
        let local = authority
            .actor_player_roster_identity(authority.local_player_runtime_id())
            .and_then(|(_, uuid)| authority.player_list_skin(uuid).map(|skin| (*uuid, skin)));
        let sequence = sequence.max(previous.and_then(|marker| marker.sequence));
        if previous.is_some_and(|marker| {
            marker.sequence == sequence
                && marker.local.as_ref().map(|(uuid, skin)| (*uuid, skin)) == local
        }) {
            return scores;
        }
        session.roster_marker = Some(RosterMarker {
            stream,
            sequence,
            local: local.map(|(uuid, skin)| (uuid, skin.clone())),
        });
        let entries = authority.player_list_roster();
        let names_changed = !session
            .known_player_names
            .iter()
            .eq(entries.iter().map(|entry| &entry.0));
        // Rows may draw a replaced name, so completion and selectors read the entries.
        if names_changed {
            session.known_player_names.clear();
            session
                .known_player_names
                .extend(entries.iter().map(|entry| Arc::clone(&entry.0)));
        }
        let changed = session.player_roster.set_entries(entries);
        let portraits = session
            .player_roster
            .set_portraits(|uuid| authority.player_list_portrait(uuid));
        scores || names_changed || changed || portraits
    }

    /// The known player-list usernames.
    pub fn known_player_names(&self) -> &[Arc<str>] {
        &self.session.known_player_names
    }

    /// Momentary gameplay input; cleared along with the roster at session boundaries.
    /// Whether the held state changed.
    pub fn set_player_list_held(&mut self, held: bool) -> bool {
        std::mem::replace(&mut self.session.player_list_held, held) != held
    }

    pub fn player_list_held(&self) -> bool {
        self.session.player_list_held || self.session.touch_player_list
    }

    /// Latches the player list for touch input independently of the held keyboard action.
    pub fn toggle_touch_player_list(&mut self) {
        self.session.touch_player_list = !self.session.touch_player_list;
    }

    /// Resolves a form label against the allowance shared by its entire form build.
    pub(super) fn resolve_form_text(
        &self,
        text: &protocol::FormText,
        budget: &protocol::FormTextBudget,
    ) -> String {
        self.with_raw_text_resolver(|resolver| budget.resolve(text, resolver))
    }

    /// Resolves one typed rawtext document against the retained scoreboard
    /// state, the pinned localization catalog, and the local reader
    /// identity. Score owners resolve through the authoritative
    /// id-to-display-name map (with the `*` reader sentinel handled by the
    /// resolver); selectors resolve only from retained authoritative state
    /// (`@s`, the player list for `@a`) and otherwise present as empty,
    /// counted. Nothing ever presents as JSON.
    pub(super) fn resolve_raw_text(
        &self,
        document: &protocol::RawTextDocument,
    ) -> protocol::ResolvedRawText {
        self.with_raw_text_resolver(|resolver| document.resolve(resolver))
    }

    /// Resolves a rawtext translation key: exact keys first, then server-decorated
    /// keys such as `§e%multiplayer.player.joined` through the active catalog.
    fn raw_text_translation(&self, key: &str) -> Option<Arc<str>> {
        if let Some(template) = self.translation(key) {
            return Some(template);
        }
        if !key.contains('%') {
            return None;
        }
        let resolved = Cell::new(false);
        let translate = |token: &str| {
            let value = self.translation(token);
            resolved.set(resolved.get() || value.is_some());
            value
        };
        let localized = json_ui::localize_text(key, &translate);
        if !resolved.get() {
            return None;
        }
        Some(Arc::from(localized.into_owned()))
    }

    /// Lends the current authoritative identities and catalog to a text resolution pass.
    fn with_raw_text_resolver<T>(
        &self,
        resolve: impl FnOnce(&protocol::RawTextResolver<'_>) -> T,
    ) -> T {
        let translate = |key: &str| -> Option<Arc<str>> { self.raw_text_translation(key) };
        let scoreboards = &self.session.scoreboards;
        let owner_names = &self.session.score_owner_names;
        let score = |owner: &str, objective: &str| {
            scoreboards.score_for_resolved_owner(objective, owner, |unique_id| {
                owner_names.get(&unique_id).cloned()
            })
        };
        let reader_name = &self.session.local_player_display_name;
        let known_player_names = &self.session.known_player_names;
        let selector = |selector: &str| -> Option<Arc<str>> {
            match selector.trim() {
                "@s" => Some(Arc::clone(reader_name)).filter(|name| !name.is_empty()),
                "@a" if !known_player_names.is_empty() => {
                    let mut joined = String::new();
                    for (index, name) in known_player_names.iter().enumerate() {
                        if index > 0 {
                            joined.push_str(", ");
                        }
                        joined.push_str(name);
                    }
                    Some(Arc::from(joined))
                }
                // Position- or entity-dependent selectors need live queries
                // the retained state cannot answer authoritatively.
                _ => None,
            }
        };
        resolve(&protocol::RawTextResolver {
            reader_name,
            translate: &translate,
            score: &score,
            selector: &selector,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ui::{ScoreAction, ScoreEntry, ScoreOwner, ScoreboardEvent};

    #[test]
    fn retained_scores_follow_actor_names_without_rebuilding_owner_ids() {
        let mut runtime = UiRuntime::new(1);
        let scores = &mut runtime.session.scoreboards;
        scores
            .apply(
                1,
                ScoreboardEvent::DisplayObjective {
                    display_slot: "sidebar".into(),
                    objective_name: "coins".into(),
                    display_name: "Coins".into(),
                    criteria_name: "dummy".into(),
                    sort_order: 0,
                },
            )
            .unwrap();
        scores
            .apply(
                2,
                ScoreboardEvent::Scores {
                    entries: Arc::from([ScoreEntry {
                        action: ScoreAction::Change,
                        scoreboard_id: 1,
                        objective_name: "coins".into(),
                        score: 4,
                        owner: ScoreOwner::Entity(7),
                    }]),
                },
            )
            .unwrap();
        assert!(!runtime.refresh_score_owner_names(|_| None));
        let name: Arc<str> = "Pig".into();
        assert!(runtime.refresh_score_owner_names(|_| Some(name.clone())));
        let (changed, allocations) =
            test_alloc::count(|| runtime.refresh_score_owner_names(|_| Some(name.clone())));
        assert!(!changed);
        assert_eq!(allocations, 0);
        assert!(runtime.refresh_score_owner_names(|_| Some("Dinnerbone".into())));
        assert_eq!(&*runtime.session.score_owner_names[&7], "Dinnerbone");
        runtime
            .session
            .scoreboards
            .apply(
                3,
                ScoreboardEvent::RemoveObjective {
                    objective_name: "coins".into(),
                },
            )
            .unwrap();
        assert!(runtime.refresh_score_owner_names(|_| panic!("removed owner")));
        assert!(runtime.session.score_owner_names.is_empty());
    }
}

//! Rawtext resolution against retained authoritative identity: score-owner
//! display names, the known player list, the pinned localization catalog,
//! and the local reader. Split from the runtime root to honor the
//! production line budget.

use std::sync::Arc;

use super::UiRuntime;

impl UiRuntime {
    /// Refreshes the authoritative identities rawtext resolution reads: the
    /// display names of real score owners and the player-list usernames.
    /// Bounded by the retained score and player-list caps.
    pub fn refresh_raw_text_identities(
        &mut self,
        mut resolve_owner_name: impl FnMut(i64) -> Option<Arc<str>>,
        known_player_names: Vec<Arc<str>>,
    ) -> bool {
        let score_owner_names = self
            .session
            .scoreboards
            .score_owner_ids()
            .into_iter()
            .filter_map(|unique_id| resolve_owner_name(unique_id).map(|name| (unique_id, name)))
            .collect();
        let changed = self.session.score_owner_names != score_owner_names
            || self.session.known_player_names != known_player_names;
        self.session.score_owner_names = score_owner_names;
        self.session.known_player_names = known_player_names;
        changed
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

    /// Lends the current authoritative identities and catalog to a text resolution pass.
    fn with_raw_text_resolver<T>(
        &self,
        resolve: impl FnOnce(&protocol::RawTextResolver<'_>) -> T,
    ) -> T {
        let translate = |key: &str| -> Option<Arc<str>> { self.translation(key) };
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

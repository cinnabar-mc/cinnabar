//! Shared roster answers and display policy for tab-list and name-tag badges.

use std::{
    collections::{HashMap, HashSet},
    sync::Arc,
};

use render_model::actor::skin_portrait::PendingPortrait;
use ui::mod_presentation::Spans;
use ui_screens::player_list::{Badge, RosterRow};

/// Presentation applied to a player-list row without changing its roster identity.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct RowPresentation {
    pub name: Option<Arc<str>>,
    pub annotation: Option<Arc<Spans>>,
}

/// The session's named roster entries and their tab-list rows.
#[derive(Clone, Debug, Default)]
pub struct PlayerRoster {
    entries: Vec<(Arc<str>, Arc<str>, [u8; 16])>,
    level_name: Arc<str>,
    revision: u64,
    reported: Arc<HashSet<String>>,
    contributors: Arc<HashSet<String>>,
    reported_uuids: HashSet<[u8; 16]>,
    unverified: Arc<HashSet<String>>,
    hide_badges: bool,
    rows: Vec<RosterRow>,
    presentation: HashMap<[u8; 16], RowPresentation>,
}

impl PlayerRoster {
    /// Sets this session's server-provided level display name.
    pub fn set_level_name(&mut self, name: Arc<str>) {
        self.level_name = name;
    }

    /// The level display name, empty when the server supplied none.
    pub fn level_name(&self) -> &str {
        &self.level_name
    }

    /// Rebuilds rows only when the names or spans keyed by roster UUID change.
    pub fn set_presentation(&mut self, presentation: HashMap<[u8; 16], RowPresentation>) -> bool {
        if self.presentation == presentation {
            return false;
        }
        self.presentation = presentation;
        self.rebadge();
        true
    }
    /// Replaces the `(username, xuid, uuid)` roster; the revision advances only when it changed.
    /// Whether it changed.
    pub fn set_entries(&mut self, entries: Vec<(Arc<str>, Arc<str>, [u8; 16])>) -> bool {
        let changed = self.entries != entries;
        if changed {
            self.entries = entries;
            self.rows.clear();
            self.revision = self.revision.wrapping_add(1);
            tracing::debug!(
                players = self.entries.len(),
                identities = self.xuids().count(),
                uuid_keys = self
                    .entries
                    .iter()
                    .filter(|(_, xuid, _)| !bridge::valid_cinnabar_xuid(xuid))
                    .count(),
                "Cinnabar UI roster changed"
            );
            self.rebadge();
        }
        changed
    }

    /// Advances with every roster change, so lookups are sent only for new rosters.
    pub fn revision(&self) -> u64 {
        self.revision
    }

    /// The roster's nonempty XUIDs.
    pub fn xuids(&self) -> impl Iterator<Item = &str> {
        self.entries
            .iter()
            .map(|(_, xuid, _)| &**xuid)
            .filter(|xuid| !xuid.is_empty())
    }

    /// Chooses one lookup key per player, preferring a valid XUID over their UUID.
    pub fn lookup_ids(&self) -> impl Iterator<Item = String> + '_ {
        self.entries.iter().map(|(_, xuid, uuid)| {
            if bridge::valid_cinnabar_xuid(xuid) {
                xuid.to_string()
            } else {
                uuid::Uuid::from_bytes(*uuid).to_string()
            }
        })
    }

    /// Whether [`Self::set_cinnabar`] with `reported` would change nothing.
    pub fn cinnabar_is(&self, reported: &Arc<HashSet<String>>) -> bool {
        Arc::ptr_eq(&self.reported, reported)
    }

    /// Applies the XUIDs and UUIDs the API reported as Cinnabar players.
    pub fn set_cinnabar(&mut self, reported: Arc<HashSet<String>>) {
        if !Arc::ptr_eq(&self.reported, &reported) {
            // Match only the canonical lowercase keys that lookup_ids emits.
            self.reported_uuids = reported
                .iter()
                .filter_map(|key| {
                    let uuid = uuid::Uuid::parse_str(key).ok()?;
                    (uuid.hyphenated().encode_lower(&mut [0; 36]) == key.as_str())
                        .then_some(uuid.into_bytes())
                })
                .collect();
            self.reported = reported;
            self.rebadge();
            tracing::debug!(
                found = self.reported.len(),
                rows = self.rows.iter().filter(|row| row.badge.is_some()).count(),
                "Cinnabar UI badges updated"
            );
        }
    }

    /// Whether [`Self::set_contributors`] with `contributors` would change nothing.
    pub fn contributors_are(&self, contributors: &Arc<HashSet<String>>) -> bool {
        Arc::ptr_eq(&self.contributors, contributors)
    }

    /// Applies the reported XUIDs and UUIDs that belong to contributors, who have their own badge.
    pub fn set_contributors(&mut self, contributors: Arc<HashSet<String>>) {
        if !self.contributors_are(&contributors) {
            self.contributors = contributors;
            self.rebadge();
        }
    }

    /// Whether [`Self::set_unverified`] with `unverified` would change nothing.
    pub fn unverified_are(&self, unverified: &Arc<HashSet<String>>) -> bool {
        Arc::ptr_eq(&self.unverified, unverified)
    }

    /// Applies the reported XUIDs and UUIDs whose build did not prove release CI made it.
    pub fn set_unverified(&mut self, unverified: Arc<HashSet<String>>) {
        if !self.unverified_are(&unverified) {
            self.unverified = unverified;
            self.rebadge();
        }
    }

    /// One tab-list row per entry, in roster order.
    pub fn rows(&self) -> &[RosterRow] {
        &self.rows
    }

    /// Refreshes heads by UUID, including listed players outside actor render distance.
    /// Whether any changed.
    pub fn set_portraits<'a>(
        &mut self,
        portrait: impl Fn(&[u8; 16]) -> Option<&'a PendingPortrait>,
    ) -> bool {
        let mut changed = false;
        for ((_, _, uuid), row) in self.entries.iter().zip(&mut self.rows) {
            let next = portrait(uuid);
            if row.portrait.as_ref() != next {
                row.portrait = next.cloned();
                changed = true;
            }
        }
        changed
    }

    /// Controls both tab-list and name-tag badges without changing API visibility or answers.
    /// Whether the choice changed.
    pub fn set_show_badges(&mut self, show: bool) -> bool {
        let hide = !show;
        if self.hide_badges == hide {
            return false;
        }
        self.hide_badges = hide;
        self.rebadge();
        true
    }

    /// Whether any visible name could need a roster identity lookup.
    pub fn has_visible_badges(&self) -> bool {
        !self.hide_badges && !self.reported.is_empty()
    }

    /// The badge this roster identity shows while it is reported and badges are not hidden.
    /// An unverified build shows as one even for a contributor.
    pub fn badge(&self, xuid: &str, uuid: &[u8; 16]) -> Option<Badge> {
        let shown = self.has_visible_badges()
            && ((!xuid.is_empty() && self.reported.contains(xuid))
                || self.reported_uuids.contains(uuid));
        shown.then(|| {
            if listed(&self.unverified, xuid, uuid) {
                Badge::Unverified
            } else if listed(&self.contributors, xuid, uuid) {
                Badge::Contributor
            } else {
                Badge::Gem
            }
        })
    }

    /// Rebuilds tab rows only when roster identities, API answers or display policy change.
    fn rebadge(&mut self) {
        self.rows = self
            .entries
            .iter()
            .enumerate()
            .map(|(index, (name, xuid, uuid))| {
                let row = self.presentation.get(uuid);
                RosterRow {
                    name: Arc::clone(row.and_then(|r| r.name.as_ref()).unwrap_or(name)),
                    badge: self.badge(xuid, uuid),
                    annotation: row.and_then(|r| r.annotation.clone()),
                    portrait: self.rows.get(index).and_then(|row| row.portrait.clone()),
                }
            })
            .collect();
    }
}

/// Whether `ids` holds this player's XUID or roster UUID.
fn listed(ids: &HashSet<String>, xuid: &str, uuid: &[u8; 16]) -> bool {
    let mut buffer = [0; 36];
    let uuid = uuid::Uuid::from_bytes(*uuid);
    (!xuid.is_empty() && ids.contains(xuid))
        || ids.contains(&*uuid.hyphenated().encode_lower(&mut buffer))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Builds a named roster fixture with a fixed UUID.
    fn entry(name: &str, xuid: &str) -> (Arc<str>, Arc<str>, [u8; 16]) {
        (name.into(), xuid.into(), [0; 16])
    }

    /// Reads the rendered badge decision for each tab row.
    fn badges(roster: &PlayerRoster) -> Vec<(&str, bool)> {
        roster
            .rows()
            .iter()
            .map(|row| (&*row.name, row.badge.is_some()))
            .collect()
    }

    /// Badges follow both the roster and the reported set, and only roster changes advance the revision.
    #[test]
    fn badges_join_reported_xuids_to_roster_entries() {
        let mut roster = PlayerRoster::default();
        roster.set_entries(vec![
            entry("Alex", "11"),
            entry("Steve", ""),
            entry("Zoe", "33"),
        ]);
        let revision = roster.revision();
        assert_eq!(roster.xuids().collect::<Vec<_>>(), ["11", "33"]);
        roster.set_cinnabar(Arc::new(HashSet::from(["33".to_owned(), String::new()])));
        assert_eq!(
            badges(&roster),
            [("Alex", false), ("Steve", false), ("Zoe", true)]
        );
        roster.set_entries(vec![
            entry("Alex", "11"),
            entry("Steve", ""),
            entry("Zoe", "33"),
        ]);
        assert_eq!(roster.revision(), revision);
        roster.set_entries(vec![entry("Alex", "11")]);
        assert_ne!(roster.revision(), revision);
        assert_eq!(badges(&roster), [("Alex", false)]);
    }

    /// Two players sharing a display name are badged by their own XUIDs, never by the name.
    #[test]
    fn same_name_entries_keep_their_own_identity() {
        let mut roster = PlayerRoster::default();
        roster.set_entries(vec![
            entry("Alex", ""),
            entry("Alex", "11"),
            entry("Alex", "22"),
        ]);
        roster.set_cinnabar(Arc::new(HashSet::from(["11".to_owned()])));
        assert_eq!(
            badges(&roster),
            [("Alex", false), ("Alex", true), ("Alex", false)]
        );
    }

    /// Both surfaces use the same setting and answer, including the cache's expiry publication.
    #[test]
    fn display_setting_and_expiry_hide_both_surfaces() {
        let mut roster = PlayerRoster::default();
        roster.set_entries(vec![entry("ExamplePlayer", "11")]);
        let shown = |roster: &PlayerRoster| {
            assert_eq!(roster.rows()[0].badge, roster.badge("11", &[0; 16]));
            roster.rows()[0].badge.is_some()
        };
        roster.set_cinnabar(Arc::new(HashSet::from(["11".to_owned()])));
        assert!(shown(&roster));
        roster.set_show_badges(false);
        assert!(!shown(&roster));
        roster.set_show_badges(true);
        assert!(shown(&roster));
        roster.set_cinnabar(Arc::default());
        assert!(!shown(&roster));
        roster.set_show_badges(false);
        roster.set_cinnabar(Arc::new(HashSet::from(["11".to_owned()])));
        assert!(!shown(&roster));
    }

    /// Contributors and unverified builds have their own badges, by XUID or UUID, on both surfaces alike.
    #[test]
    fn marked_players_have_their_own_badge_while_it_shows() {
        let uuid = uuid::Uuid::from_u128(7);
        let mut roster = PlayerRoster::default();
        roster.set_entries(vec![
            entry("Alex", "11"),
            entry("Steve", "22"),
            ("Zoe".into(), "".into(), uuid.into_bytes()),
        ]);
        let own = |roster: &PlayerRoster| {
            let rows: Vec<Option<Badge>> = roster.rows().iter().map(|row| row.badge).collect();
            assert_eq!(rows[0], roster.badge("11", &[0; 16]));
            assert_eq!(rows[2], roster.badge("", uuid.as_bytes()));
            rows
        };
        let contributors = Arc::new(HashSet::from(["11".to_owned(), uuid.to_string()]));
        let unverified = Arc::new(HashSet::from(["22".to_owned(), uuid.to_string()]));
        roster.set_contributors(Arc::clone(&contributors));
        roster.set_unverified(Arc::clone(&unverified));
        assert!(roster.contributors_are(&contributors) && roster.unverified_are(&unverified));
        assert_eq!(
            own(&roster),
            [None; 3],
            "marked players show no badge until reported"
        );
        roster.set_cinnabar(Arc::new(HashSet::from([
            "11".to_owned(),
            "22".to_owned(),
            uuid.to_string(),
        ])));
        let [gem, contributor, grey] =
            [Badge::Gem, Badge::Contributor, Badge::Unverified].map(Some);
        assert_eq!(own(&roster), [contributor, grey, grey]);
        roster.set_show_badges(false);
        assert_eq!(own(&roster), [None; 3]);
        roster.set_show_badges(true);
        roster.set_unverified(Arc::default());
        assert_eq!(own(&roster), [contributor, gem, contributor]);
        roster.set_contributors(Arc::default());
        assert_eq!(own(&roster), [gem; 3]);
    }

    /// Servers that omit XUIDs still badge by UUID, and mixed rosters key each player by XUID first.
    #[test]
    fn missing_xuids_fall_back_to_uuid() {
        let uuid = uuid::Uuid::from_u128(0x0011_2233_4455_6677_8899_aabb_ccdd_eeff);
        let mut roster = PlayerRoster::default();
        roster.set_entries(vec![
            ("Alex".into(), "11".into(), [1; 16]),
            ("Steve".into(), "".into(), uuid.into_bytes()),
        ]);
        assert_eq!(
            roster.lookup_ids().collect::<Vec<_>>(),
            ["11", "00112233-4455-6677-8899-aabbccddeeff"]
        );
        roster.set_cinnabar(Arc::new(HashSet::from([uuid.to_string()])));
        assert_eq!(badges(&roster), [("Alex", false), ("Steve", true)]);
        assert!(roster.badge("", uuid.as_bytes()).is_some());
        roster.set_cinnabar(Arc::new(HashSet::from([
            uuid.simple().to_string(),
            uuid.to_string().to_uppercase(),
        ])));
        assert!(roster.badge("", uuid.as_bytes()).is_none());
        assert_eq!(badges(&roster), [("Alex", false), ("Steve", false)]);
    }

    /// Spans follow each row's UUID, survive badge changes and clear when withdrawn.
    #[test]
    fn display_names_and_annotations_follow_roster_uuids() {
        let mut roster = PlayerRoster::default();
        roster.set_entries(vec![
            ("Alex".into(), "11".into(), [1; 16]),
            ("Alex".into(), "22".into(), [2; 16]),
        ]);
        let spans = Arc::new(Spans {
            spans: [ui::mod_presentation::Span {
                text: "3".into(),
                color: [1.; 4],
            }]
            .into(),
            position: ui::mod_presentation::SpanPosition::After,
        });
        let reported = Arc::new(HashSet::from(["22".to_owned()]));
        roster.set_cinnabar(Arc::clone(&reported));
        roster.set_contributors(reported);
        let revision = roster.revision();
        roster.set_presentation(HashMap::from([(
            [2; 16],
            RowPresentation {
                name: Some("Alias".into()),
                annotation: Some(Arc::clone(&spans)),
            },
        )]));
        assert_eq!(roster.revision(), revision);
        assert_eq!(&*roster.rows()[0].name, "Alex");
        assert_eq!(&*roster.entries[1].0, "Alex");
        assert!(roster.rows()[0].annotation.is_none());
        assert_eq!(roster.rows()[1].annotation, Some(Arc::clone(&spans)));
        assert_eq!(roster.rows()[0].badge, None);
        assert_eq!(roster.rows()[1].badge, Some(Badge::Contributor));
        roster.set_show_badges(false);
        assert_eq!(roster.rows()[1].badge, None);
        assert_eq!(roster.rows()[1].annotation, Some(spans));
        assert_eq!(&*roster.rows()[1].name, "Alias");
        roster.set_presentation(HashMap::new());
        assert_eq!(&*roster.rows()[1].name, "Alex");
        assert!(roster.rows().iter().all(|row| row.annotation.is_none()));
    }

    #[test]
    fn portraits_follow_uuids_and_survive_badge_changes() {
        let mut roster = PlayerRoster::default();
        roster.set_entries(vec![
            ("Alex".into(), "11".into(), [1; 16]),
            ("Alex".into(), "22".into(), [2; 16]),
        ]);
        let portrait = PendingPortrait::default();
        let revision = roster.revision();
        let refresh = |roster: &mut PlayerRoster| {
            roster.set_portraits(|uuid| (*uuid == [1; 16]).then_some(&portrait))
        };
        assert!(refresh(&mut roster));
        assert!(!refresh(&mut roster));
        assert_eq!(roster.rows()[0].portrait.as_ref(), Some(&portrait));
        assert!(roster.rows()[1].portrait.is_none());
        roster.set_cinnabar(Arc::new(HashSet::from(["11".into()])));
        roster.set_show_badges(false);
        assert_eq!(roster.rows()[0].portrait.as_ref(), Some(&portrait));
        assert_eq!(roster.revision(), revision);
        roster.set_entries(vec![("Alex".into(), "22".into(), [2; 16])]);
        assert!(roster.rows()[0].portrait.is_none());
        assert!(!refresh(&mut roster));
    }
}

//! Shared roster answers and display policy for tab-list and name-tag badges.

use std::{
    collections::{HashMap, HashSet},
    sync::Arc,
};

use ui::mod_presentation::Spans;
use ui_screens::player_list::RosterRow;

/// Maximum shared roster portraits. The app checks this against the surface read limit.
pub const MAX_PLAYER_HEADS: usize = 128;

/// An immutable skin and its lazy result, including failed extraction.
#[derive(Clone, Debug)]
struct Portrait {
    skin: render_api::StandardSkin,
    image: Arc<std::sync::OnceLock<Option<render_model::UiTexturePage>>>,
}

impl Portrait {
    /// Shares the same image across roster snapshots and every surface.
    fn image(&self) -> Option<&render_model::UiTexturePage> {
        self.image
            .get_or_init(|| render_model::actor::skin_portrait::extract(&self.skin))
            .as_ref()
    }
}

/// The session's named roster entries and their tab-list rows.
#[derive(Clone, Debug, Default)]
pub struct PlayerRoster {
    entries: Vec<(Arc<str>, Arc<str>, [u8; 16])>,
    level_name: Arc<str>,
    revision: u64,
    reported: Arc<HashSet<String>>,
    hide_badges: bool,
    rows: Vec<RosterRow>,
    portraits: HashMap<[u8; 16], Portrait>,
    annotations: HashMap<[u8; 16], Arc<Spans>>,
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

    /// Replaces the mod spans drawn on roster rows, keyed by the player's roster UUID; rows
    /// rebuild only when the spans change.
    /// Whether the annotations changed.
    pub fn set_annotations(&mut self, annotations: HashMap<[u8; 16], Arc<Spans>>) -> bool {
        if self.annotations == annotations {
            return false;
        }
        self.annotations = annotations;
        self.rebadge();
        true
    }
    /// Replaces the `(username, xuid, uuid)` roster; the revision advances only when it changed.
    /// Whether it changed.
    pub fn set_entries(&mut self, entries: Vec<(Arc<str>, Arc<str>, [u8; 16])>) -> bool {
        let changed = self.entries != entries;
        if changed {
            self.portraits.retain(|uuid, _| {
                entries
                    .iter()
                    .take(MAX_PLAYER_HEADS)
                    .any(|entry| &entry.2 == uuid)
            });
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
            self.reported = reported;
            self.rebadge();
            tracing::debug!(
                found = self.reported.len(),
                rows = self.rows.iter().filter(|row| row.badged).count(),
                "Cinnabar UI badges updated"
            );
        }
    }

    /// One tab-list row per entry, in roster order.
    pub fn rows(&self) -> &[RosterRow] {
        &self.rows
    }

    /// Refreshes skins by UUID, including listed players outside actor render distance.
    /// Whether any changed.
    pub fn set_skins(
        &mut self,
        skin: impl Fn(&[u8; 16]) -> Option<render_api::StandardSkin>,
    ) -> bool {
        let mut changed = false;
        for (index, ((_, _, uuid), row)) in self.entries.iter().zip(&mut self.rows).enumerate() {
            let next = skin(uuid);
            if index < MAX_PLAYER_HEADS
                && self.portraits.get(uuid).map(|old| &old.skin) != next.as_ref()
            {
                self.portraits.remove(uuid);
                if let Some(skin) = &next {
                    self.portraits.insert(
                        *uuid,
                        Portrait {
                            skin: skin.clone(),
                            image: Default::default(),
                        },
                    );
                }
            }
            changed |= row.skin != next;
            row.skin = next;
        }
        changed
    }

    /// Resolves only a current listed player in this world, including after runtime ID reuse.
    pub fn player_head(
        &self,
        authority: &client_world::WorldAuthority,
        id: u64,
    ) -> Option<&render_model::UiTexturePage> {
        let (_, uuid) = authority.actor_player_roster_identity(id)?;
        let portrait = self.portraits.get(uuid)?;
        let protocol::PlayerSkin::Standard(current) = authority.player_list_skin(uuid)? else {
            return None;
        };
        if current != &portrait.skin {
            return None;
        }
        portrait.image()
    }

    /// Shares extraction with the roster painter, which supplies its own missing-face fallback.
    pub(super) fn row_head(&self, index: usize) -> Option<render_model::UiTexturePage> {
        self.portraits
            .get(&self.entries.get(index)?.2)?
            .image()
            .cloned()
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

    /// Whether this roster identity has a visible, currently reported badge.
    pub fn has_badge(&self, xuid: &str, uuid: &[u8; 16]) -> bool {
        let mut buffer = [0; 36];
        let uuid = uuid::Uuid::from_bytes(*uuid);
        !self.hide_badges
            && ((!xuid.is_empty() && self.reported.contains(xuid))
                || self
                    .reported
                    .contains(&*uuid.hyphenated().encode_lower(&mut buffer)))
    }

    /// Rebuilds tab rows only when roster identities, API answers or display policy change.
    fn rebadge(&mut self) {
        self.rows = self
            .entries
            .iter()
            .enumerate()
            .map(|(index, (name, xuid, uuid))| RosterRow {
                name: Arc::clone(name),
                badged: self.has_badge(xuid, uuid),
                annotation: self.annotations.get(uuid).cloned(),
                skin: self.rows.get(index).and_then(|row| row.skin.clone()),
            })
            .collect();
    }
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
            .map(|row| (&*row.name, row.badged))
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
        roster.set_cinnabar(Arc::new(HashSet::from(["11".to_owned()])));
        assert!(roster.rows()[0].badged && roster.has_badge("11", &[0; 16]));
        roster.set_show_badges(false);
        assert!(!roster.rows()[0].badged && !roster.has_badge("11", &[0; 16]));
        roster.set_show_badges(true);
        assert!(roster.rows()[0].badged && roster.has_badge("11", &[0; 16]));
        roster.set_cinnabar(Arc::default());
        assert!(!roster.rows()[0].badged && !roster.has_badge("11", &[0; 16]));
        roster.set_show_badges(false);
        roster.set_cinnabar(Arc::new(HashSet::from(["11".to_owned()])));
        assert!(!roster.rows()[0].badged && !roster.has_badge("11", &[0; 16]));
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
        assert!(roster.has_badge("", uuid.as_bytes()));
    }

    /// Spans follow each row's UUID, survive badge changes and clear when withdrawn.
    #[test]
    fn annotations_follow_roster_uuids() {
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
        roster.set_annotations(HashMap::from([([2; 16], Arc::clone(&spans))]));
        assert!(roster.rows()[0].annotation.is_none());
        assert_eq!(roster.rows()[1].annotation, Some(Arc::clone(&spans)));
        roster.set_show_badges(false);
        assert_eq!(roster.rows()[1].annotation, Some(spans));
        roster.set_annotations(HashMap::new());
        assert!(roster.rows().iter().all(|row| row.annotation.is_none()));
    }

    #[test]
    fn player_heads_share_results_until_replacement_or_departure() {
        let mut roster = PlayerRoster::default();
        let count = mod_api::MAX_PLAYER_HEADS;
        roster.set_entries(
            (0..=count)
                .map(|i| {
                    (
                        Arc::from("Player"),
                        Arc::from(""),
                        (i as u128).to_le_bytes(),
                    )
                })
                .collect(),
        );
        let skin = |shade| render_api::StandardSkin {
            width: 64,
            height: 64,
            rgba8: [shade, 100, 120, 255].repeat(64 * 64).into(),
            cape: None,
            geometry: None,
        };
        let original = skin(80);
        roster.set_skins(|_| Some(original.clone()));
        assert_eq!(roster.portraits.len(), count);
        assert!(roster.row_head(count).is_none());
        let snapshot = roster.clone();
        let first = roster.row_head(0).unwrap();
        let copy = snapshot.row_head(0).unwrap();
        assert!(std::ptr::eq(
            first.pixels().as_ptr(),
            copy.pixels().as_ptr()
        ));
        roster.set_skins(|_| Some(skin(90)));
        assert_ne!(first.identity(), roster.row_head(0).unwrap().identity());
        roster.set_entries(Vec::new());
        assert!(roster.portraits.is_empty());
    }

    #[test]
    fn skins_follow_uuids_and_survive_badge_changes() {
        let mut roster = PlayerRoster::default();
        roster.set_entries(vec![
            ("Alex".into(), "11".into(), [1; 16]),
            ("Alex".into(), "22".into(), [2; 16]),
        ]);
        let skin = render_api::StandardSkin {
            width: 64,
            height: 64,
            rgba8: vec![255; 64 * 64 * 4].into(),
            cape: None,
            geometry: None,
        };
        let revision = roster.revision();
        roster.set_skins(|uuid| (*uuid == [1; 16]).then(|| skin.clone()));
        assert_eq!(roster.rows()[0].skin, Some(skin.clone()));
        assert!(roster.rows()[1].skin.is_none());
        roster.set_cinnabar(Arc::new(HashSet::from(["11".into()])));
        roster.set_show_badges(false);
        assert_eq!(roster.rows()[0].skin, Some(skin));
        assert_eq!(roster.revision(), revision);
        roster.set_entries(vec![("Alex".into(), "22".into(), [2; 16])]);
        assert!(roster.rows()[0].skin.is_none());
    }
}

//! Shared roster answers and display policy for tab-list and name-tag badges.

use std::{
    collections::{HashMap, HashSet},
    sync::Arc,
};

use render_model::{UiTexturePage, actor::skin_portrait::PendingPortrait};
use ui::mod_presentation::Spans;
use ui_screens::player_list::{Badge, RosterRow};

/// Atlas namespace owning the always-published roster head rasters mods may draw by key.
pub const PLAYER_HEADS_NAMESPACE: &str = "client-raster:player-heads/";

/// Most roster heads published at once — half the atlas's shared raster budget, which the
/// tab list, mod surfaces and the local player head also draw from. Larger rosters publish
/// only the first eligible entries in roster order.
const MAX_PLAYER_HEAD_RASTERS: usize = 256;

/// The raster key a finished roster head publishes under for `name`: the roster name verbatim
/// after the namespace, so names with spaces or non-ASCII letters key like any other. `None`
/// only for an empty name.
pub fn player_head_key(name: &str) -> Option<String> {
    (!name.is_empty()).then(|| format!("{PLAYER_HEADS_NAMESPACE}{name}"))
}

/// One roster entry's published head identity; see [`PlayerRoster::head_signature`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HeadSignatureEntry {
    /// The roster name the raster key derives from.
    pub name: Arc<str>,
    /// The roster UUID, distinguishing same-name entries.
    pub uuid: [u8; 16],
    /// The finished portrait's dimensions and content identity, `None` while it draws or
    /// cannot produce one.
    pub head: Option<([u32; 2], [u8; 32])>,
}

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

    /// Every finished head as `(key, page)` pairs for `set_client_rasters`, capped at
    /// [`MAX_PLAYER_HEAD_RASTERS`] so the namespace leaves room for other painters; entries
    /// whose portrait is still drawing are skipped.
    pub fn head_pages(&self) -> Vec<(String, UiTexturePage)> {
        self.entries
            .iter()
            .zip(&self.rows)
            .filter_map(|((name, _, _), row)| {
                let page = row.portrait.as_ref()?.page()?;
                Some((player_head_key(name)?, page.clone()))
            })
            .take(MAX_PLAYER_HEAD_RASTERS)
            .collect()
    }

    /// One cheap fingerprint per roster entry, in roster order; equal signatures mean
    /// [`Self::head_pages`] would publish the same map, so callers can skip rebuilding it.
    pub fn head_signature(&self) -> Vec<HeadSignatureEntry> {
        self.entries
            .iter()
            .zip(&self.rows)
            .map(|((name, _, uuid), row)| HeadSignatureEntry {
                name: Arc::clone(name),
                uuid: *uuid,
                head: row
                    .portrait
                    .as_ref()
                    .and_then(|portrait| portrait.page())
                    .map(|page| (page.dimensions(), page.identity())),
            })
            .collect()
    }

    /// Whether `signature` from [`Self::head_signature`] still describes the roster, compared
    /// without allocating so per-frame callers can skip the rebuild.
    pub fn head_signature_is(&self, signature: &[HeadSignatureEntry]) -> bool {
        self.entries.len() == signature.len()
            && self.entries.iter().zip(signature).zip(&self.rows).all(
                |(((name, _, uuid), cached), row)| {
                    name.as_ref() == cached.name.as_ref()
                        && *uuid == cached.uuid
                        && cached.head
                            == row
                                .portrait
                                .as_ref()
                                .and_then(|portrait| portrait.page())
                                .map(|page| (page.dimensions(), page.identity()))
                },
            )
    }

    /// Whether any roster entry has a finished head `head_pages` would publish.
    pub fn has_finished_heads(&self) -> bool {
        self.entries
            .iter()
            .zip(&self.rows)
            .any(|((name, _, _), row)| {
                player_head_key(name).is_some()
                    && row
                        .portrait
                        .as_ref()
                        .is_some_and(|portrait| portrait.page().is_some())
            })
    }

    /// The published raster key of the roster entry named `name`, once its head portrait has
    /// finished. An exact name wins over a case-insensitive one when both are listed, and a
    /// match only reports a key while its entry is inside the published prefix.
    pub fn head_key_named(&self, name: &str) -> Option<String> {
        let wanted = self
            .entries
            .iter()
            .position(|(entry, _, _)| entry.as_ref() == name)
            .or_else(|| {
                self.entries
                    .iter()
                    .position(|(entry, _, _)| entry.eq_ignore_ascii_case(name))
            })?;
        self.entries
            .iter()
            .zip(&self.rows)
            .enumerate()
            .filter(|(_, ((name, _, _), row))| {
                player_head_key(name).is_some()
                    && row
                        .portrait
                        .as_ref()
                        .is_some_and(|portrait| portrait.page().is_some())
            })
            .take(MAX_PLAYER_HEAD_RASTERS)
            .find(|(index, _)| *index == wanted)
            .and_then(|(_, ((name, _, _), _))| player_head_key(name))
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

    /// A finished head portrait drawn from a minimal valid skin.
    fn finished_portrait() -> PendingPortrait {
        let side = 64u32;
        let mut rgba = vec![0u8; (side * side * 4) as usize];
        for y in 8..16 {
            for x in 8..16 {
                let offset = ((y * side + x) * 4) as usize;
                rgba[offset..offset + 4].copy_from_slice(&[x as u8, y as u8, 40, 255]);
            }
        }
        let portrait = PendingPortrait::default();
        portrait.finish(&render_api::StandardSkin {
            width: side,
            height: side,
            rgba8: rgba.into(),
            cape: None,
            geometry: None,
        });
        portrait
    }

    /// Only finished portraits publish, under the roster name verbatim; lookups ignore ASCII
    /// case only when no exact name matches.
    #[test]
    fn head_pages_and_named_keys_follow_finished_portraits() {
        let mut roster = PlayerRoster::default();
        roster.set_entries(vec![
            ("Alex".into(), "11".into(), [1; 16]),
            ("No Head".into(), "22".into(), [2; 16]),
            ("weird name!".into(), "33".into(), [3; 16]),
        ]);
        let portrait = finished_portrait();
        roster.set_portraits(|uuid| (*uuid == [1; 16] || *uuid == [3; 16]).then_some(&portrait));
        let pages = roster.head_pages();
        assert_eq!(pages.len(), 2);
        assert_eq!(pages[0].0, "client-raster:player-heads/Alex");
        assert_eq!(pages[1].0, "client-raster:player-heads/weird name!");
        assert!(pages[0].1.resident_dimensions()[0] > 0);
        assert_eq!(
            roster.head_key_named("alex").as_deref(),
            Some("client-raster:player-heads/Alex")
        );
        assert_eq!(roster.head_key_named("No Head"), None);
        assert_eq!(
            roster.head_key_named("weird name!").as_deref(),
            Some("client-raster:player-heads/weird name!")
        );
        assert_eq!(roster.head_key_named("Nobody"), None);
    }

    /// The signature fingerprints each entry's head state so publishers can skip rebuilds
    /// while nothing that `head_pages` publishes has changed.
    #[test]
    fn head_signature_tracks_finished_portraits() {
        let mut roster = PlayerRoster::default();
        roster.set_entries(vec![
            ("Alex".into(), "11".into(), [1; 16]),
            ("Bo".into(), "22".into(), [2; 16]),
        ]);
        let pending = roster.head_signature();
        assert_eq!(pending.len(), 2);
        assert!(pending.iter().all(|entry| entry.head.is_none()));
        let portrait = finished_portrait();
        roster.set_portraits(|uuid| (*uuid == [1; 16]).then_some(&portrait));
        let finished = roster.head_signature();
        assert_ne!(pending, finished);
        assert!(finished[0].head.is_some());
        assert!(finished[1].head.is_none());
        assert_eq!(finished, roster.head_signature());
        roster.set_entries(vec![
            ("Alex".into(), "11".into(), [1; 16]),
            ("Bo".into(), "22".into(), [2; 16]),
        ]);
        roster.set_portraits(|uuid| (*uuid == [1; 16]).then_some(&portrait));
        assert_eq!(finished, roster.head_signature());
    }

    /// An exact roster name wins over an earlier case-insensitive match.
    #[test]
    fn head_key_named_prefers_the_exact_name() {
        let mut roster = PlayerRoster::default();
        roster.set_entries(vec![
            ("ALEX".into(), "11".into(), [1; 16]),
            ("Alex".into(), "22".into(), [2; 16]),
        ]);
        let portrait = finished_portrait();
        roster.set_portraits(|_| Some(&portrait));
        assert_eq!(
            roster.head_key_named("Alex").as_deref(),
            Some("client-raster:player-heads/Alex")
        );
        assert_eq!(
            roster.head_key_named("ALEX").as_deref(),
            Some("client-raster:player-heads/ALEX")
        );
        assert_eq!(
            roster.head_key_named("alex").as_deref(),
            Some("client-raster:player-heads/ALEX")
        );
    }

    /// Rosters past the publish cap key only the published prefix, in roster order.
    #[test]
    fn head_pages_and_named_keys_stop_at_the_publish_cap() {
        let mut roster = PlayerRoster::default();
        roster.set_entries(
            (0..=MAX_PLAYER_HEAD_RASTERS)
                .map(|index| {
                    let mut uuid = [0; 16];
                    uuid[..8].copy_from_slice(&(index as u64).to_le_bytes());
                    (
                        std::sync::Arc::from(format!("p{index}")),
                        std::sync::Arc::from(index.to_string()),
                        uuid,
                    )
                })
                .collect(),
        );
        let portrait = finished_portrait();
        roster.set_portraits(|_| Some(&portrait));
        assert_eq!(roster.head_pages().len(), MAX_PLAYER_HEAD_RASTERS);
        let last = format!("p{}", MAX_PLAYER_HEAD_RASTERS - 1);
        let past = format!("p{MAX_PLAYER_HEAD_RASTERS}");
        assert_eq!(
            roster.head_key_named(&last).as_deref(),
            Some(format!("client-raster:player-heads/{last}").as_str())
        );
        assert_eq!(roster.head_key_named(&past), None);
    }
}

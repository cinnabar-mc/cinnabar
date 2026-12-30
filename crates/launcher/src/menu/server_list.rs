//! Sections of the server list, their saved order and visibility, and the rows they hold.
//! Section order, visibility and pins never change which server is selected.

use super::server_directory::{DirectoryServer, MAX_PARTNERS, MAX_POPULAR, Relationship};
use super::view::{MenuFeeds, MenuServerCard, MenuView, SavedServer, ServerDetails};
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use serde_json::{Map, Value, value::RawValue};
use std::{
    borrow::Cow,
    collections::{BTreeMap, BTreeSet, HashSet},
};

/// Declares every section with its settings key and heading, in default list order.
macro_rules! server_groups {
    ($($group:ident($key:literal, $label:literal)),+ $(,)?) => {
        #[derive(Clone, Copy, Debug, Eq, PartialEq)]
        pub enum ServerGroup { $($group),+ }

        impl ServerGroup {
            /// Every section in default order.
            pub const ALL: [Self; [$($key),+].len()] = [$(Self::$group),+];

            /// The name saved in the settings file, which must never change.
            pub const fn key(self) -> &'static str {
                match self { $(Self::$group => $key),+ }
            }

            pub const fn label(self) -> &'static str {
                match self { $(Self::$group => $label),+ }
            }
        }
    };
}

server_groups! {
    Saved("saved", "Custom servers"),
    Partner("partners", "Cinnabar partners"),
    Popular("popular", "Popular on Cinnabar"),
    Featured("featured", "Featured experiences"),
    Creator("creator", "Creator experiences"),
}

impl ServerGroup {
    fn from_key(key: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|group| group.key() == key)
    }

    /// Whether a row here may show before the player picks one. A section of partner or
    /// sponsored servers must return false.
    pub const fn auto_selects(self) -> bool {
        match self {
            Self::Saved | Self::Popular | Self::Featured | Self::Creator => true,
            Self::Partner => false,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ServerListAction {
    Toggle(ServerGroup),
    MoveBefore(ServerGroup, Option<ServerGroup>),
}

/// One keyboard or controller step of a section through the list.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SectionStep {
    Up,
    Down,
}

impl SectionStep {
    /// The move that takes `group` past its neighbour in `listed`; `None` at that end.
    pub fn action(self, group: ServerGroup, listed: &[ServerGroup]) -> Option<ServerListAction> {
        let at = listed.iter().position(|other| *other == group)?;
        let before = match self {
            Self::Up => Some(listed[at.checked_sub(1)?]),
            Self::Down => {
                listed.get(at + 1)?;
                listed.get(at + 2).copied()
            }
        };
        Some(ServerListAction::MoveBefore(group, before))
    }
}

/// The groups in the `order` and `collapsed` arrays that clients without `sections` read.
/// Those clients reset every setting unless both arrays hold exactly these three.
const LEGACY_GROUPS: [ServerGroup; 3] = [
    ServerGroup::Featured,
    ServerGroup::Creator,
    ServerGroup::Saved,
];

#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
struct Section {
    id: String,
    collapsed: bool,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ServerListPreferences {
    /// Holds every known group once, and sections only a newer client knows in their place.
    sections: Vec<Section>,
    pub(super) pinned_catalog: BTreeSet<String>,
}

/// Adds each of `defaults` missing from `sections` after its nearest default predecessor.
fn insert_missing<'a>(
    sections: &mut Vec<Section>,
    defaults: impl IntoIterator<Item = &'a str>,
    collapsed: impl Fn(&str) -> bool,
) {
    let mut next = 0;
    for id in defaults {
        let at = sections.iter().position(|section| section.id == id);
        let at = at.unwrap_or_else(|| {
            let section = Section {
                id: id.to_owned(),
                collapsed: collapsed(id),
            };
            sections.insert(next, section);
            next
        });
        next = at + 1;
    }
}

impl Default for ServerListPreferences {
    fn default() -> Self {
        Self::from_stored(&Value::Null)
    }
}

impl Serialize for ServerListPreferences {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        #[derive(Serialize)]
        struct Stored<'a> {
            order: Vec<&'static str>,
            collapsed: [bool; LEGACY_GROUPS.len()],
            sections: &'a [Section],
            pinned_catalog: &'a BTreeSet<String>,
        }
        Stored {
            order: self
                .order()
                .into_iter()
                .filter(|group| LEGACY_GROUPS.contains(group))
                .map(ServerGroup::key)
                .collect(),
            collapsed: LEGACY_GROUPS.map(|group| self.collapsed(group)),
            sections: &self.sections,
            pinned_catalog: &self.pinned_catalog,
        }
        .serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for ServerListPreferences {
    /// Never fails on well-formed JSON, because an error here would reset every setting. Raw
    /// fields have no depth limit, so one that can't be parsed is dropped alone.
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let stored = Box::<RawValue>::deserialize(deserializer)?;
        let fields: BTreeMap<String, &RawValue> =
            serde_json::from_str(stored.get()).unwrap_or_default();
        let fields: Map<_, _> = fields
            .into_iter()
            .filter_map(|(name, field)| Some((name, serde_json::from_str(field.get()).ok()?)))
            .collect();
        Ok(Self::from_stored(&Value::Object(fields)))
    }
}

impl ServerListPreferences {
    /// Keeps the usable entries. `sections` wins over the arrays older clients left.
    fn from_stored(stored: &Value) -> Self {
        let list = |field: &str| {
            let entries = stored.get(field).and_then(Value::as_array);
            entries.into_iter().flatten()
        };
        let legacy_collapsed = |id: &str| {
            LEGACY_GROUPS
                .iter()
                .position(|group| group.key() == id)
                .and_then(|index| stored.get("collapsed")?.get(index)?.as_bool())
                .unwrap_or_default()
        };
        let mut sections: Vec<_> = list("sections")
            .filter_map(|entry| {
                let collapsed = entry.get("collapsed").and_then(Value::as_bool);
                Some(Section {
                    id: entry.get("id")?.as_str()?.to_owned(),
                    collapsed: collapsed.unwrap_or_default(),
                })
            })
            .collect();
        if sections.is_empty() {
            sections = list("order")
                .filter_map(Value::as_str)
                .map(|id| Section {
                    id: id.to_owned(),
                    collapsed: legacy_collapsed(id),
                })
                .collect();
        }
        let mut seen = HashSet::new();
        sections.retain(|section| seen.insert(section.id.clone()));
        insert_missing(
            &mut sections,
            ServerGroup::ALL.map(ServerGroup::key),
            legacy_collapsed,
        );
        Self {
            sections,
            pinned_catalog: list("pinned_catalog")
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect(),
        }
    }

    /// Every known section in the player's order.
    pub fn order(&self) -> [ServerGroup; ServerGroup::ALL.len()] {
        let mut order = ServerGroup::ALL;
        let known = self
            .sections
            .iter()
            .filter_map(|section| ServerGroup::from_key(&section.id));
        for (slot, group) in order.iter_mut().zip(known) {
            *slot = group;
        }
        order
    }

    /// Catalog pins follow the endpoint across catalog refreshes and section changes.
    pub fn catalog_pinned(&self, address: &str) -> bool {
        self.pinned_catalog.contains(address)
    }

    fn index(&self, group: ServerGroup) -> usize {
        self.sections
            .iter()
            .position(|section| section.id == group.key())
            .expect("every known section is stored")
    }

    pub fn collapsed(&self, group: ServerGroup) -> bool {
        self.sections[self.index(group)].collapsed
    }

    pub(super) fn apply(&mut self, action: ServerListAction) -> bool {
        match action {
            ServerListAction::Toggle(group) => {
                let index = self.index(group);
                self.sections[index].collapsed ^= true;
            }
            ServerListAction::MoveBefore(group, before) => {
                // Compared among known sections, so an unknown one between them stays put.
                let order = self.order();
                let next = order.iter().skip_while(|other| **other != group).nth(1);
                if before == Some(group) || before == next.copied() {
                    return false;
                }
                let from = self.index(group);
                let to = before.map_or(self.sections.len(), |before| self.index(before));
                let to = to - usize::from(to > from);
                if from < to {
                    self.sections[from..=to].rotate_left(1);
                } else {
                    self.sections[to..=from].rotate_right(1);
                }
            }
        }
        true
    }
}

/// One row of the list. A server listed in two sections has two rows, so its section is part
/// of what identifies a row.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ServerRow {
    pub group: ServerGroup,
    /// Position in the saved servers for [`ServerGroup::Saved`], in the directory's own rows for
    /// [`ServerGroup::Partner`] and [`ServerGroup::Popular`], otherwise in the catalog.
    pub index: usize,
}

impl ServerRow {
    pub const fn new(group: ServerGroup, index: usize) -> Self {
        Self { group, index }
    }
}

/// The servers behind the list's rows, borrowed from a view or the view's owner.
#[derive(Clone, Copy)]
pub struct ServerRows<'a> {
    pub saved: &'a [SavedServer],
    pub catalog: &'a [MenuServerCard],
    pub feeds: &'a MenuFeeds,
}

impl<'a> ServerRows<'a> {
    /// The catalog or directory server `row` shows; `None` for a saved or unknown one.
    pub fn catalog_server(self, row: ServerRow) -> Option<&'a MenuServerCard> {
        match row.group {
            ServerGroup::Saved => None,
            ServerGroup::Partner | ServerGroup::Popular => {
                self.directory_server(row).map(|server| &server.card)
            }
            ServerGroup::Featured | ServerGroup::Creator => self.catalog.get(row.index),
        }
    }

    fn directory_server(self, row: ServerRow) -> Option<&'a DirectoryServer> {
        match row.group {
            ServerGroup::Partner => Some(self.feeds.directory.partner(row.index)?.0),
            ServerGroup::Popular => self.feeds.directory.popular(row.index),
            _ => None,
        }
    }

    /// What the details panel shows beside the name of a catalog or directory server.
    pub fn details(self, row: ServerRow) -> Option<&'a ServerDetails> {
        match self.directory_server(row) {
            Some(server) => Some(&server.details),
            None => self.feeds.details.get(&self.catalog_server(row)?.address),
        }
    }

    /// Why a partner row is listed; every other section is organic.
    pub fn relationship(self, row: ServerRow) -> Option<Relationship> {
        (row.group == ServerGroup::Partner)
            .then(|| self.feeds.directory.partner(row.index))
            .flatten()
            .map(|(_, relationship)| relationship)
    }

    /// The badge on `row`: why a partner is listed, or a popular server's rank, which pins can
    /// otherwise hide. Popularity is never shown as a number of players.
    pub fn badge(self, row: ServerRow) -> Option<Cow<'static, str>> {
        match row.group {
            ServerGroup::Popular => Some(format!("#{}", row.index + 1).into()),
            _ => Some(self.relationship(row)?.label().into()),
        }
    }

    fn lists(self, row: ServerRow) -> bool {
        let creator = |wanted| {
            self.catalog_server(row).is_some_and(|server| {
                let details = self.feeds.details.get(&server.address);
                details.is_some_and(|details| details.group == "creator") == wanted
            })
        };
        match row.group {
            ServerGroup::Saved => row.index < self.saved.len(),
            ServerGroup::Partner | ServerGroup::Popular => self.catalog_server(row).is_some(),
            ServerGroup::Featured => creator(false),
            ServerGroup::Creator => creator(true),
        }
    }

    /// The rows of `group` in list order, before pins move any up.
    pub fn group(self, group: ServerGroup) -> impl Iterator<Item = ServerRow> {
        let count = match group {
            ServerGroup::Saved => self.saved.len(),
            ServerGroup::Partner => MAX_PARTNERS,
            ServerGroup::Popular => MAX_POPULAR,
            ServerGroup::Featured | ServerGroup::Creator => self.catalog.len(),
        };
        (0..count)
            .map(move |index| ServerRow::new(group, index))
            .filter(move |row| self.lists(*row))
    }

    /// The sections that have rows, in the player's order. Empty ones are not shown.
    pub fn listed_groups(self, preferences: &ServerListPreferences) -> Vec<ServerGroup> {
        let mut groups = preferences.order().to_vec();
        groups.retain(|group| self.group(*group).next().is_some());
        groups
    }

    /// The row whose details show: the picked one while it is listed, else the default.
    pub fn shown(self) -> Option<ServerRow> {
        self.feeds
            .selected_server
            .filter(|row| self.lists(*row))
            .or_else(|| self.first_row(ServerGroup::auto_selects))
    }

    /// The catalog server whose details show, unless they are a saved server's.
    pub fn shown_catalog_server(self) -> Option<&'a MenuServerCard> {
        self.shown().and_then(|row| self.catalog_server(row))
    }

    /// The first row in default section order among the groups `allowed`.
    fn first_row(self, allowed: impl Fn(ServerGroup) -> bool) -> Option<ServerRow> {
        ServerGroup::ALL
            .into_iter()
            .filter(|group| allowed(*group))
            .find_map(|group| self.group(group).next())
    }

    /// The row of the server at `address`, in `group` while it is still listed there, else in
    /// another section that may be selected for the player. It leaves saved servers out.
    pub fn find_catalog(self, group: ServerGroup, address: &str) -> Option<ServerRow> {
        std::iter::once(group)
            .chain(
                ServerGroup::ALL
                    .into_iter()
                    .filter(|group| group.auto_selects()),
            )
            .filter(|group| *group != ServerGroup::Saved)
            .flat_map(|group| self.group(group))
            .find(|row| {
                self.catalog_server(*row)
                    .is_some_and(|server| server.address == address)
            })
    }
}

impl MenuView {
    pub fn server_rows(&self) -> ServerRows<'_> {
        ServerRows {
            saved: &self.servers,
            catalog: &self.featured,
            feeds: &self.feeds,
        }
    }
}

#[cfg(test)]
mod tests;

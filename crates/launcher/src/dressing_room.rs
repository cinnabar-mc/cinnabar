//! Skin choices shared by the launcher and presentation.

use std::sync::Arc;

use serde::{Deserialize, Serialize};

mod outfits;
pub use outfits::{MAX_OUTFITS, Outfit};
mod inspection;
pub use inspection::{PlayerLook, PlayerLookKey};

pub const STARTER_SKIN_NAMES: [&str; 2] = [
    assets::starter_skins::STARTER_SKIN_SOURCES[0].name,
    assets::starter_skins::STARTER_SKIN_SOURCES[1].name,
];
pub const MAX_SKIN_NAME_BYTES: usize = 128;

/// Player clips with distinct resting arm poses in the skin selector.
pub const ARMS_OUT_FRONT_CLIP: &str = "animation.player.move.arms.zombie";
pub const RAISED_ARM_CLIP: &str = "animation.player.move.arms.statue_of_liberty";

/// The menu artwork key of a skin's thumbnail.
pub fn thumbnail_key(id: &str) -> String {
    format!("skin-thumbnail:{id}")
}

/// The menu artwork key of a cape's thumbnail.
pub fn cape_thumbnail_key(id: &str) -> String {
    format!("cape-thumbnail:{id}")
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SkinModel {
    #[default]
    Classic,
    Slim,
    Custom,
}

impl SkinModel {
    pub const fn arm_size(self) -> &'static str {
        match self {
            Self::Classic | Self::Custom => "wide",
            Self::Slim => "slim",
        }
    }

    /// Classic model identifiers; custom skins carry their own identifier in the source.
    pub const fn geometry(self) -> &'static str {
        match self {
            Self::Classic => assets::starter_skins::CLASSIC_SKIN_GEOMETRY,
            Self::Slim => assets::starter_skins::SLIM_SKIN_GEOMETRY,
            Self::Custom => "",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    SetSection(DressingRoomSection),
    SetCosmeticCategory(CosmeticCategory),
    ToggleOwnedCosmetics,
    SearchCosmetics,
    Select(usize),
    Import,
    ImportCape,
    SelectCape(Option<usize>),
    SelectCosmetic(Option<cosmetics::Item>),
    /// Describes an item without wearing it.
    InspectCosmetic(cosmetics::Item),
    InspectPlayer(PlayerLookKey),
    /// Equips or removes the described item.
    ToggleDescribedCosmetic(cosmetics::Item),
    ClearCosmeticSlot(CosmeticCategory),
    SaveOutfit,
    ApplyOutfit(usize),
    RenameOutfit(usize),
    DeleteOutfit(usize),
    SetModel(SkinModel),
    BeginRename(usize),
    BeginDelete(usize),
    BeginRenameCape(usize),
    BeginDeleteCape(usize),
    SaveRename,
    ConfirmDelete,
    Cancel,
}

/// Declares navigation and its captions from one catalog.
macro_rules! wardrobe_tabs {
    ($name:ident { $first:ident => $first_label:literal $(, $section:ident => $label:literal)* $(,)? }) => {
        #[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
        pub enum $name {
            #[default]
            $first,
            $($section,)*
        }

        impl $name {
            pub const ALL: [Self; [$first_label, $($label,)*].len()] = [Self::$first, $(Self::$section,)*];

            /// Tab caption shared by the wardrobe's navigation controls.
            pub const fn label(self) -> &'static str {
                match self { Self::$first => $first_label, $(Self::$section => $label,)* }
            }
        }
    };
}

wardrobe_tabs! { DressingRoomSection { Skins => "Skins", Capes => "Capes", Cosmetics => "Cosmetics", Outfits => "Outfits", Inspector => "Inspect" } }
wardrobe_tabs! {
    CosmeticCategory {
        All => "All",
        Head => "Head",
        Face => "Face",
        Back => "Back",
        Body => "Body",
        Pet => "Pet",
        Aura => "Aura",
        Cape => "Cape",
    }
}

impl CosmeticCategory {
    /// Includes every slot in All and the matching equipment slot in each named category.
    pub fn includes_slot(self, slot: &str) -> bool {
        self == Self::All || self.label().eq_ignore_ascii_case(slot)
    }

    /// The categories that are equipment slots, in display order.
    pub fn slots() -> impl Iterator<Item = Self> {
        Self::ALL
            .into_iter()
            .filter(|category| *category != Self::All)
    }
}

/// Catalog tag of items everyone may wear; it names no collection.
const FREE_TAG: &str = "free";
/// Catalog tag of items players cannot obtain themselves; the gallery lists them only once owned.
const EXCLUSIVE_TAG: &str = "exclusive";

/// One catalog collection in the gallery, after its slot and ownership filters.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CosmeticCollection {
    pub name: String,
    pub owned: usize,
    pub total: usize,
    /// Items beside their index in `cosmetics::Item::all`, owned ones first.
    pub items: Vec<(usize, cosmetics::Item)>,
}

/// The player-facing name of the collection an item's first descriptive tag declares.
pub fn collection_name(item: cosmetics::Item) -> String {
    let mut name = item
        .descriptor()
        .tags
        .iter()
        .find(|tag| ![FREE_TAG, EXCLUSIVE_TAG, cosmetics::cloth_cape_tag()].contains(&tag.as_str()))
        .map_or_else(|| "other".to_owned(), |tag| tag.replace(['_', '-'], " "));
    if let Some(first) = name.get_mut(..1) {
        first.make_ascii_uppercase();
    }
    name
}

/// The player-facing name of an item's equipment slot.
pub fn slot_label(item: cosmetics::Item) -> &'static str {
    CosmeticCategory::slots()
        .find(|category| category.includes_slot(item.descriptor().equipment_slot()))
        .map_or("", CosmeticCategory::label)
}

fn listed(item: cosmetics::Item) -> bool {
    item.is_owned()
        || !item
            .descriptor()
            .tags
            .iter()
            .any(|tag| tag == EXCLUSIVE_TAG)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SkinEditorMode {
    Rename,
    Delete,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SkinEditorTarget {
    Skin,
    Cape,
    Outfit,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SkinEditor {
    pub index: usize,
    pub mode: SkinEditorMode,
    pub draft: String,
    pub target: SkinEditorTarget,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DressingRoomSkin {
    pub id: String,
    pub name: String,
    /// The original runtime asset or the private immutable imported PNG.
    pub path: String,
    pub imported: bool,
    pub model: SkinModel,
    /// Minimum engine version carried by the selected model.
    pub engine_version: Arc<str>,
    pub skin: render_api::StandardSkin,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DressingRoomCape {
    pub id: String,
    pub name: String,
    pub path: String,
    pub cape: render_api::CapeImage,
    pub imported: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DressingRoomView {
    pub section: DressingRoomSection,
    pub cosmetic_category: CosmeticCategory,
    pub owned_cosmetics_only: bool,
    pub cosmetic_query: String,
    /// The item last chosen in the gallery, worn or not.
    pub inspected_cosmetic: Option<cosmetics::Item>,
    pub skins: Arc<[DressingRoomSkin]>,
    pub selected: Option<usize>,
    pub busy: bool,
    pub message: Option<String>,
    pub editor: Option<SkinEditor>,
    pub capes: Arc<[DressingRoomCape]>,
    pub selected_cape: Option<usize>,
    pub selected_cosmetics: cosmetics::Slots,
    pub outfits: Arc<[Outfit]>,
    pub nearby_looks: Arc<[PlayerLook]>,
    pub inspected_player: Option<PlayerLookKey>,
}

impl DressingRoomView {
    pub fn selected_skin(&self) -> Option<&DressingRoomSkin> {
        self.selected.and_then(|index| self.skins.get(index))
    }

    pub fn selected_cape(&self) -> Option<&DressingRoomCape> {
        self.selected_cape.and_then(|index| self.capes.get(index))
    }

    /// The owned item worn in a slot; `All` is no slot.
    pub fn worn_cosmetic(&self, category: CosmeticCategory) -> Option<cosmetics::Item> {
        if category == CosmeticCategory::All {
            return None;
        }
        cosmetics::worn_in(
            &self.selected_cosmetics,
            &category.label().to_ascii_lowercase(),
        )
    }

    pub fn is_wearing(&self, item: cosmetics::Item) -> bool {
        cosmetics::worn_in(&self.selected_cosmetics, item.descriptor().equipment_slot())
            == Some(item)
    }

    /// Whether any slot has a saved choice, including one that currently cannot be worn.
    pub fn has_saved_cosmetics(&self) -> bool {
        self.selected_cosmetics.values().any(Option::is_some)
    }

    /// The last chosen item while the gallery lists it. Nothing stands in for it, so its button
    /// never acts on an item the player did not choose.
    pub fn described_cosmetic(&self) -> Option<cosmetics::Item> {
        self.inspected_cosmetic
            .and_then(|item| cosmetics::Item::from_id(item.id()))
            .filter(|item| {
                listed(*item)
                    && (item.is_owned() || !self.owned_cosmetics_only)
                    && self
                        .cosmetic_category
                        .includes_slot(item.descriptor().equipment_slot())
                    && matches_query(*item, &self.cosmetic_query.trim().to_lowercase())
            })
    }

    /// Groups the filtered gallery by collection, those with owned items first. Counts cover
    /// every listed item of the category, including those the ownership filter hides.
    pub fn cosmetic_collections(&self) -> Vec<CosmeticCollection> {
        let query = self.cosmetic_query.trim().to_lowercase();
        let mut collections: Vec<CosmeticCollection> = Vec::new();
        for (index, item) in cosmetics::Item::all().into_iter().enumerate() {
            if !listed(item)
                || !self
                    .cosmetic_category
                    .includes_slot(item.descriptor().equipment_slot())
                || !matches_query(item, &query)
            {
                continue;
            }
            let name = collection_name(item);
            let at = collections
                .iter()
                .position(|collection| collection.name == name)
                .unwrap_or_else(|| {
                    collections.push(CosmeticCollection {
                        name,
                        owned: 0,
                        total: 0,
                        items: Vec::new(),
                    });
                    collections.len() - 1
                });
            let collection = &mut collections[at];
            let owned = item.is_owned();
            collection.total += 1;
            collection.owned += usize::from(owned);
            if owned || !self.owned_cosmetics_only {
                collection.items.push((index, item));
            }
        }
        collections.retain(|collection| !collection.items.is_empty());
        for collection in &mut collections {
            collection.items.sort_by_key(|(_, item)| !item.is_owned());
        }
        collections.sort_by_key(|collection| collection.owned == 0);
        collections
    }

    /// Every enabled cosmetics control in reading order.
    pub fn cosmetic_focus(&self) -> Vec<Action> {
        let worn: Vec<_> = CosmeticCategory::slots()
            .filter(|category| self.worn_cosmetic(*category).is_some())
            .collect();
        let mut actions = Vec::new();
        if self.has_saved_cosmetics() {
            actions.push(Action::SelectCosmetic(None));
        }
        actions.extend(worn.into_iter().map(Action::ClearCosmeticSlot));
        actions.push(Action::SearchCosmetics);
        actions.push(Action::ToggleOwnedCosmetics);
        actions.extend(
            CosmeticCategory::ALL
                .into_iter()
                .map(Action::SetCosmeticCategory),
        );
        actions.extend(
            self.cosmetic_collections()
                .into_iter()
                .flat_map(|collection| collection.items)
                .map(|(_, item)| Action::InspectCosmetic(item)),
        );
        actions.extend(
            self.described_cosmetic()
                .filter(|item| item.is_owned())
                .map(Action::ToggleDescribedCosmetic),
        );
        actions
    }

    pub fn active_skin(&self) -> Option<render_api::StandardSkin> {
        let mut skin = self.selected_skin()?.skin.clone();
        skin.cape = self.selected_cape().map(|entry| entry.cape.clone());
        Some(skin)
    }
}

/// Matches names, collections and slots using the same terms shown by the gallery.
fn matches_query(item: cosmetics::Item, query: &str) -> bool {
    query.is_empty()
        || item.name().to_lowercase().contains(query)
        || collection_name(item).to_lowercase().contains(query)
        || slot_label(item).to_lowercase().contains(query)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(name: &str, tags: &[&str], free: bool) -> cosmetics::Item {
        let asset = cosmetics::Asset {
            url: String::new(),
            sha256: String::new(),
            bytes: 0,
        };
        cosmetics::Item::admit(cosmetics::Descriptor {
            id: format!("fixture:{name}"),
            slot: "aura".into(),
            display_name: name.into(),
            tags: tags.iter().map(|tag| (*tag).to_owned()).collect(),
            free,
            assets: cosmetics::Assets {
                geometry: asset.clone(),
                texture: asset,
                animation: None,
            },
            geometry_id: String::new(),
            attachment_bone: "body".into(),
            offset: [0.0; 3],
            render_flags: cosmetics::RenderFlags {
                double_sided: false,
                emissive: false,
            },
        })
        .unwrap()
    }

    fn wearing(items: &[cosmetics::Item]) -> DressingRoomView {
        DressingRoomView {
            section: DressingRoomSection::Cosmetics,
            cosmetic_category: CosmeticCategory::Aura,
            selected_cosmetics: items
                .iter()
                .map(|item| (item.descriptor().slot.clone(), Some(item.id().into())))
                .collect(),
            ..DressingRoomView::default()
        }
    }

    #[test]
    fn collections_put_owned_items_first_and_count_what_the_filter_hides() {
        let locked = item("group-locked", &["mixed_set"], false);
        let paid = item("group-paid", &["locked-set"], false);
        let free = item("group-free", &["free", "mixed_set"], true);
        let untagged = item("group-untagged", &["free"], true);
        let mut view = wearing(&[]);
        let groups = |view: &DressingRoomView| {
            view.cosmetic_collections()
                .into_iter()
                .filter(|group| ["Mixed set", "Locked set", "Other"].contains(&&*group.name))
                .map(|group| {
                    let items: Vec<_> = group.items.iter().map(|(_, item)| *item).collect();
                    (group.name, group.owned, group.total, items)
                })
                .collect::<Vec<_>>()
        };
        let mixed = |items| ("Mixed set".to_owned(), 1, 2, items);
        let other = ("Other".to_owned(), 1, 1, vec![untagged]);
        assert_eq!(
            groups(&view),
            [
                mixed(vec![free, locked]),
                other.clone(),
                ("Locked set".to_owned(), 0, 1, vec![paid]),
            ]
        );
        view.owned_cosmetics_only = true;
        assert_eq!(groups(&view), [mixed(vec![free]), other]);
        let all = cosmetics::Item::all();
        for (index, item) in view
            .cosmetic_collections()
            .into_iter()
            .flat_map(|group| group.items)
        {
            assert_eq!(all[index], item, "indices address the whole catalog");
        }
    }

    #[test]
    fn exclusive_items_are_listed_only_for_their_owners() {
        let hidden = item("exclusive-unowned", &["club", "exclusive"], false);
        let shown = item("exclusive-owned", &["club", "exclusive"], false);
        cosmetics::set_ownership("1", &[shown.id().into()]);
        let mut view = wearing(&[]);
        let club = view
            .cosmetic_collections()
            .into_iter()
            .find(|group| group.name == "Club")
            .unwrap();
        assert_eq!((club.owned, club.total), (1, 1));
        assert_eq!(club.items[0].1, shown);
        view.inspected_cosmetic = Some(hidden);
        assert_ne!(view.described_cosmetic(), Some(hidden));
        assert!(
            !view
                .cosmetic_focus()
                .contains(&Action::InspectCosmetic(hidden))
        );
        cosmetics::set_ownership("", &[]);
        assert!(
            view.cosmetic_collections()
                .iter()
                .all(|group| group.name != "Club"),
            "a withdrawn grant hides the item again"
        );
    }

    #[test]
    fn a_worn_slot_ignores_items_the_account_no_longer_owns() {
        let free = item("worn-free", &["worn"], true);
        let lost = item("worn-lost", &["worn"], false);
        let mut view = wearing(&[free]);
        assert_eq!(view.worn_cosmetic(CosmeticCategory::Aura), Some(free));
        assert_eq!(view.worn_cosmetic(CosmeticCategory::All), None);
        assert_eq!(view.described_cosmetic(), None, "nothing was chosen yet");
        view.inspected_cosmetic = Some(lost);
        assert_eq!(view.described_cosmetic(), Some(lost));
        let focus = view.cosmetic_focus();
        assert!(focus.contains(&Action::ClearCosmeticSlot(CosmeticCategory::Aura)));
        assert!(focus.contains(&Action::InspectCosmetic(lost)));
        assert!(!focus.contains(&Action::ToggleDescribedCosmetic(lost)));
        view.owned_cosmetics_only = true;
        assert_eq!(
            view.described_cosmetic(),
            None,
            "Owned only hides a locked item everywhere"
        );
        view.owned_cosmetics_only = false;
        assert_eq!(view.described_cosmetic(), Some(lost));
        view.cosmetic_category = CosmeticCategory::Pet;
        assert_eq!(
            view.described_cosmetic(),
            None,
            "a slot tab describes only its own items"
        );
        let view = wearing(&[lost]);
        assert_eq!(view.worn_cosmetic(CosmeticCategory::Aura), None);
        assert!(!view.is_wearing(lost));
        assert!(
            view.cosmetic_focus()
                .contains(&Action::SelectCosmetic(None)),
            "a saved choice stays removable while it cannot be worn"
        );
    }

    #[test]
    fn search_previews_without_changing_equipment_and_inspector_follows_actor_lifetime() {
        let worn = item("flight equipped", &["wardrobe"], true);
        let candidate = item("flight preview", &["try on"], false);
        let mut view = wearing(&[worn]);
        view.cosmetic_query = " TRY ON ".to_owned();
        view.inspected_cosmetic = Some(candidate);
        assert_eq!(view.cosmetic_collections()[0].items[0].1, candidate);
        assert_eq!(view.preview_cosmetics(&[worn]).as_ref(), &[candidate]);
        assert!(view.is_wearing(worn));
        assert!(!view.is_wearing(candidate));
        view.section = DressingRoomSection::Inspector;
        let key = PlayerLookKey {
            session: 1,
            actor: 2,
            spawn: 3,
        };
        view.inspected_player = Some(key);
        view.nearby_looks = [PlayerLook {
            key,
            name: "RiverBuilder".into(),
            cosmetics: [candidate].into(),
        }]
        .into();
        assert_eq!(view.preview_cosmetics(&[worn]).as_ref(), &[candidate]);
        Arc::make_mut(&mut view.nearby_looks)[0].key.spawn += 1;
        assert_eq!(view.preview_cosmetics(&[worn]).as_ref(), &[worn]);
    }

    #[test]
    fn cosmetic_categories_use_known_equipment_slots() {
        assert_eq!(CosmeticCategory::default(), CosmeticCategory::All);
        for category in CosmeticCategory::ALL {
            if category != CosmeticCategory::All {
                assert!(cosmetics::known_slot(
                    &category.label().to_ascii_lowercase()
                ));
            }
        }
        assert!(CosmeticCategory::All.includes_slot("face"));
        assert!(CosmeticCategory::Head.includes_slot("head"));
        assert!(!CosmeticCategory::Head.includes_slot("back"));
        assert!(CosmeticCategory::Back.includes_slot("back"));
        assert!(!CosmeticCategory::Back.includes_slot("head"));
    }

    #[test]
    fn every_schema_slot_has_exactly_one_named_category() {
        for slot in cosmetics::known_slots() {
            let named = CosmeticCategory::ALL
                .into_iter()
                .filter(|category| *category != CosmeticCategory::All)
                .filter(|category| category.includes_slot(slot))
                .count();
            assert_eq!(named, 1, "slot {slot} needs one gallery filter");
        }
        assert_eq!(CosmeticCategory::ALL.len(), cosmetics::SLOT_COUNT + 1);
    }
}

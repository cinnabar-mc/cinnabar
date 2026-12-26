//! Skin choices shared by the launcher and presentation.

use std::sync::Arc;

use serde::{Deserialize, Serialize};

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
    ToggleCosmeticFilter,
    SetCosmeticCategory(CosmeticCategory),
    Select(usize),
    Import,
    ImportCape,
    SelectCape(Option<usize>),
    SelectCosmetic(Option<cosmetics::Item>),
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

wardrobe_tabs! { DressingRoomSection { Skins => "Skins", Capes => "Capes", Cosmetics => "Cosmetics" } }
wardrobe_tabs! {
    CosmeticCategory {
        All => "All",
        Head => "Head",
        Face => "Face",
        Back => "Back",
        Body => "Body",
        Pet => "Pet",
        Aura => "Aura",
    }
}

impl CosmeticCategory {
    /// Includes every slot in All and the matching equipment slot in each named category.
    pub fn includes_slot(self, slot: &str) -> bool {
        self == Self::All || self.label().eq_ignore_ascii_case(slot)
    }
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
    pub cosmetic_filter_open: bool,
    pub skins: Arc<[DressingRoomSkin]>,
    pub selected: Option<usize>,
    pub busy: bool,
    pub message: Option<String>,
    pub editor: Option<SkinEditor>,
    pub capes: Arc<[DressingRoomCape]>,
    pub selected_cape: Option<usize>,
    pub selected_cosmetics: cosmetics::Slots,
}

impl DressingRoomView {
    pub fn selected_skin(&self) -> Option<&DressingRoomSkin> {
        self.selected.and_then(|index| self.skins.get(index))
    }

    pub fn selected_cape(&self) -> Option<&DressingRoomCape> {
        self.selected_cape.and_then(|index| self.capes.get(index))
    }

    pub fn active_skin(&self) -> Option<render_api::StandardSkin> {
        let mut skin = self.selected_skin()?.skin.clone();
        skin.cape = self.selected_cape().map(|entry| entry.cape.clone());
        Some(skin)
    }
}

#[cfg(test)]
mod tests {
    use super::CosmeticCategory;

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

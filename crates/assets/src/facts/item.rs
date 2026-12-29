/// Canonical fishing-rod identity used by its cast presentation.
pub const FISHING_ROD_IDENTIFIER: &str = "minecraft:fishing_rod";
/// Canonical brush identity; a held brush keeps the attack button live during a use.
pub const BRUSH_IDENTIFIER: &str = "minecraft:brush";
/// Canonical ender eye identity; its throw has no admitted use profile.
pub const ENDER_EYE_IDENTIFIER: &str = "minecraft:ender_eye";
/// Canonical goat horn identity; its use has no admitted use profile.
pub const GOAT_HORN_IDENTIFIER: &str = "minecraft:goat_horn";
/// Canonical arrow identity used by item presentation.
pub const ARROW_IDENTIFIER: &str = "minecraft:arrow";
/// Canonical firework rocket identity; its hover text lists flight and explosions.
pub const FIREWORK_ROCKET_IDENTIFIER: &str = "minecraft:firework_rocket";
/// Canonical firework star identity; its hover text describes its explosion.
pub const FIREWORK_STAR_IDENTIFIER: &str = "minecraft:firework_star";
/// Item atlas key whose variants are the tipped arrow icons.
pub const TIPPED_ARROW_ATLAS_KEY: &str = "tipped_arrow";
/// Identifies harness items independently of their color and runtime network ID.
pub const HARNESS_TAG: &str = "minecraft:harness";

/// Returns a canonical harness identifier's color; item tags determine membership.
pub fn harness_color(identifier: &str) -> Option<&str> {
    identifier
        .strip_prefix("minecraft:")?
        .strip_suffix("_harness")
}

/// Suffix shared by the retail actor-placer (spawn egg) item identities.
pub const SPAWN_EGG_SUFFIX: &str = "_spawn_egg";

/// Legacy generic spawn egg identity; metadata selects the actor.
pub const SPAWN_EGG_IDENTIFIER: &str = "minecraft:spawn_egg";

/// Legacy item names the client's vanilla item registration aliases to a retail identity.
pub const LEGACY_ITEM_ALIASES: &[(&str, &str)] = &[(
    "minecraft:fireball",
    super::VanillaItem::FireCharge.identifier(),
)];

/// Canonical identity used to request the totem's presentation assets.
pub const TOTEM_IDENTIFIER: &str = "minecraft:totem_of_undying";
/// Canonical identity whose carried artwork distinguishes exhausted wings.
pub const ELYTRA_IDENTIFIER: &str = "minecraft:elytra";
/// Read-only book identity retained outside the pinned retail census.
pub(super) const WRITTEN_BOOK_IDENTIFIER: &str = "minecraft:written_book";

/// Canonical wolf armour identity, the only animal armour without a material.
const WOLF_ARMOR_IDENTIFIER: &str = "minecraft:wolf_armor";

/// Native filled-map identity used for session admission outside the retail census.
pub const FILLED_MAP_IDENTIFIER: &str = "minecraft:filled_map";
/// Canonical empty-map identity used by cartography table recipes.
pub const EMPTY_MAP_IDENTIFIER: &str = super::VanillaItem::EmptyMap.identifier();
/// Canonical paper identity used by cartography table recipes.
pub const PAPER_IDENTIFIER: &str = "minecraft:paper";
/// Canonical compass identity used by cartography table recipes.
pub const COMPASS_IDENTIFIER: &str = super::VanillaItem::Compass.identifier();
/// Canonical glass-pane identity used by cartography map locking.
pub const GLASS_PANE_IDENTIFIER: &str = "minecraft:glass_pane";
/// Canonical empty bucket identity; legacy filled variants carry nonzero metadata.
pub const EMPTY_BUCKET_IDENTIFIER: &str = "minecraft:bucket";
/// Canonical block-item identity whose placement targets water sources.
pub const FROG_SPAWN_IDENTIFIER: &str = "minecraft:frog_spawn";
/// Canonical lily pad identity, which also places on water sources.
pub const LILY_PAD_IDENTIFIER: &str = "minecraft:waterlily";
/// Canonical empty glass bottle identity, which fills from a targeted water source.
pub const GLASS_BOTTLE_IDENTIFIER: &str = "minecraft:glass_bottle";

/// Matches bucket-shaped names for conservative callers; this does not establish item behavior.
pub fn has_bucket_name(identifier: &str) -> bool {
    EMPTY_BUCKET_IDENTIFIER
        .split_once(':')
        .is_some_and(|(_, name)| identifier.ends_with(name))
}

/// Matches vanilla's boat and raft items, with or without a chest.
pub fn is_boat_item(identifier: &str) -> bool {
    identifier
        .strip_prefix("minecraft:")
        .is_some_and(|name| name.ends_with("_boat") || name.ends_with("_raft"))
}

/// Matches vanilla's plain and dyed bundles.
pub fn is_bundle_item(identifier: &str) -> bool {
    identifier
        .strip_prefix("minecraft:")
        .is_some_and(|name| name == "bundle" || name.ends_with("_bundle"))
}

/// Whether a native item that takes the interact button supplies its own interact text. The
/// boosting sticks take it, but have text only from a mount; `None` for every other item.
pub fn native_interact_text(identifier: &str) -> Option<bool> {
    const EMPTY_MAP: &str = super::VanillaItem::EmptyMap.identifier();
    match identifier {
        FISHING_ROD_IDENTIFIER
        | EMPTY_MAP
        | WRITTEN_BOOK_IDENTIFIER
        | "minecraft:writable_book" => Some(true),
        "minecraft:carrot_on_a_stick" | "minecraft:warped_fungus_on_a_stick" => Some(false),
        _ => None,
    }
}

/// Canonical banner identity used by stack-aware loom admission.
pub const BANNER_IDENTIFIER: &str = "minecraft:banner";

use crate::{
    item::{
        armour::{ItemArmour, ItemArmourSlot},
        durability::ItemDurability,
        fuel::ItemFuel,
        glint::ItemGlint,
        grip::ItemGrip,
    },
    item_use::ItemUseProfile,
};
use serde::{Deserialize, Serialize};

macro_rules! flags {
    ($name:ident, $($flag:ident = $bit:expr),+ $(,)?) => {
        #[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
        #[serde(transparent)]
        pub struct $name(pub u64);
        impl $name {
            $(pub const $flag: Self = Self(1 << $bit);)+
            pub const ALL: Self = Self(0 $(| Self::$flag.0)+);
            /// Tests a compiled flag without examining an identifier.
            pub const fn contains(self, flag: Self) -> bool { self.0 & flag.0 == flag.0 }
            /// Combines independently admitted flags.
            pub fn insert(&mut self, flag: Self) { self.0 |= flag.0; }
        }
    };
}

flags!(
    ItemTraits,
    GLIDER = 0,
    POWDER_SNOW_WALKER = 1,
    CREATIVE_NO_BREAK = 2,
    COSMETIC_HEAD = 3,
    BOOK = 4,
    ENCHANTED_BOOK = 5,
    SWORD = 6,
    AXE = 7,
    PICKAXE = 8,
    SHOVEL = 9,
    HOE = 10,
    SHEARS = 11,
    SPEAR = 12,
    TRIDENT = 13,
    BOW = 14,
    CROSSBOW = 15,
    SHIELD = 16,
    FISHING_ROD = 17,
    FLINT_AND_STEEL = 18,
    CARROT_STICK = 19,
    FUNGUS_STICK = 20,
    COMPASS = 21,
    BRUSH = 22,
    MACE = 23,
    SPYGLASS = 24,
);
flags!(
    ContainerRoles,
    BREWING_FUEL = 0,
    BREWING_BOTTLE = 1,
    LOOM_BANNER = 2,
    LOOM_DYE = 3,
    LOOM_PATTERN = 4,
    SMITHING_INPUT = 5,
    SMITHING_MATERIAL = 6,
    SMITHING_TEMPLATE = 7,
    HORSE_SADDLE = 8,
    HORSE_ARMOUR = 9,
    HORSE_DECOR = 10,
    BEACON_PAYMENT = 11,
    CARTOGRAPHY_MAP = 12,
    ENCHANTING_LAPIS = 13,
);

/// A tag index in this carrier's sorted, version-bound vocabulary.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ItemTag(pub(super) u8);

/// All pinned tag memberships in one numeric mask.
#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(transparent)]
pub struct ItemTagSet(pub u128);
impl ItemTagSet {
    /// Tests membership using a tag admitted by this carrier.
    pub const fn contains(self, tag: ItemTag) -> bool {
        self.0 & (1 << tag.0) != 0
    }
    /// Adds a tag during compilation or session admission.
    pub fn insert(&mut self, tag: ItemTag) {
        self.0 |= 1 << tag.0;
    }
}

/// A declared use animation, resolved once from server component text.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ItemUseAnimationFact {
    None,
    Eat,
    Drink,
    Block,
    Bow,
    Camera,
    Spear,
    Crossbow,
    Spyglass,
    Brush,
}

impl ItemUseAnimationFact {
    /// Resolves supported animation contract values; unknown strings stay unavailable.
    pub fn from_component(name: &str) -> Option<Self> {
        Some(match name {
            "none" => Self::None,
            "eat" => Self::Eat,
            "drink" => Self::Drink,
            "block" => Self::Block,
            "bow" => Self::Bow,
            "camera" => Self::Camera,
            "spear" => Self::Spear,
            "crossbow" => Self::Crossbow,
            "spyglass" => Self::Spyglass,
            "brush" => Self::Brush,
            _ => return None,
        })
    }
}

/// Tool material admitted independently from the item's family.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ItemTier {
    Wood,
    Stone,
    Copper,
    Iron,
    Gold,
    Diamond,
    Netherite,
}

impl ItemTier {
    /// Destroy speed of a tool of this material, shown as its efficiency and used by mining.
    #[must_use]
    pub const fn destroy_speed(self) -> u32 {
        match self {
            Self::Wood => 2,
            Self::Stone => 4,
            Self::Copper => 5,
            Self::Iron => 6,
            Self::Diamond => 8,
            Self::Netherite => 9,
            Self::Gold => 12,
        }
    }
}

/// The tooltip naming and duration route for an admitted potion item.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum PotionForm {
    Drinkable,
    Splash,
    Lingering,
}

impl PotionForm {
    /// The localization suffix for this potion form.
    pub const fn name_suffix(self) -> &'static str {
        match self {
            Self::Drinkable => ".name",
            Self::Splash => ".splash.name",
            Self::Lingering => ".linger.name",
        }
    }

    /// Converts the bottled effect duration to its displayed application duration.
    pub const fn duration_divisor(self) -> u32 {
        match self {
            Self::Drinkable | Self::Splash => 1,
            Self::Lingering => 4,
        }
    }
}

/// Native armour texture materials that are absent from tool-tier tags.
#[derive(Clone, Copy, Debug, Deserialize, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ArmourMaterial {
    Leather,
    Iron,
    Gold,
    Diamond,
    Copper,
    Netherite,
}

impl ArmourMaterial {
    /// Maps supported tool-tier materials to their armour texture domain.
    const fn from_tier(tier: ItemTier) -> Option<Self> {
        Some(match tier {
            ItemTier::Wood | ItemTier::Stone => return None,
            ItemTier::Copper => Self::Copper,
            ItemTier::Iron => Self::Iron,
            ItemTier::Gold => Self::Gold,
            ItemTier::Diamond => Self::Diamond,
            ItemTier::Netherite => Self::Netherite,
        })
    }

    /// Horse and nautilus armour points, measured with entity attacks in Bedrock 26.60.6.
    const fn mount_protection(self) -> u32 {
        match self {
            Self::Leather => 3,
            Self::Copper => 4,
            Self::Iron => 5,
            Self::Gold => 7,
            Self::Diamond => 11,
            Self::Netherite => 19,
        }
    }

    /// Gives the native armour arrays one material-to-index mapping.
    const fn texture_index(self) -> u8 {
        match self {
            Self::Leather => 1,
            Self::Iron => 2,
            Self::Gold => 3,
            Self::Diamond => 4,
            Self::Copper => 5,
            Self::Netherite => 6,
        }
    }

    /// Toughness and tenths of full knockback resistance each piece of player or mount armour adds.
    #[must_use]
    pub const fn toughness_and_knockback_resistance(self) -> (u32, u32) {
        match self {
            Self::Diamond => (2, 0),
            Self::Netherite => (3, 1),
            Self::Leather | Self::Iron | Self::Gold | Self::Copper => (0, 0),
        }
    }

    /// Names the trim material whose palette uses its darker variant on this armour.
    #[must_use]
    pub const fn trim_material(self) -> &'static str {
        match self {
            Self::Leather => "leather",
            Self::Iron => "iron",
            Self::Gold => "gold",
            Self::Diamond => "diamond",
            Self::Copper => "copper",
            Self::Netherite => "netherite",
        }
    }
}

/// An exact material identity or a pinned material tag used for anvil repair.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ItemRepairMaterial {
    Item(i32),
    Tag(u8),
}

/// Small item facts copied into the negotiated numeric registry.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ItemFact {
    pub traits: ItemTraits,
    pub roles: ContainerRoles,
    /// Legacy UI renderer key for a pinned beacon payment icon.
    pub beacon_payment_key: Option<i64>,
    /// Editability of a readable held book; absent for unrelated items.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub book_editable: Option<bool>,
    /// Naming and duration route for potion tooltips.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub potion_form: Option<PotionForm>,
    /// Rules still awaiting complete behavior evidence stay marked provisional.
    pub provisional_traits: ItemTraits,
    pub provisional_roles: ContainerRoles,
    pub tags: ItemTagSet,
    pub armour: ItemArmour,
    /// Equipment admission can be known even when protection is unresolved.
    pub armour_slot: Option<ItemArmourSlot>,
    pub tier: Option<ItemTier>,
    #[serde(default)]
    pub armour_material: Option<ArmourMaterial>,
    pub repair: Option<ItemRepairMaterial>,
    pub repair_provisional: bool,
    pub durability: ItemDurability,
    pub fuel: ItemFuel,
    pub grip: ItemGrip,
    pub glint: ItemGlint,
    pub max_stack_size: Option<u8>,
    pub allow_off_hand: Option<bool>,
    pub offhand_provisional: bool,
    pub use_profile: Option<u16>,
    pub use_animation: Option<ItemUseAnimationFact>,
    pub use_duration_ticks: Option<u32>,
}
impl ItemFact {
    /// Reads the compiled ingredient tag used by decorated-pot artwork admission.
    pub fn is_decorated_pot_ingredient(&self) -> bool {
        static TAG: std::sync::OnceLock<ItemTag> = std::sync::OnceLock::new();
        self.tags.contains(*TAG.get_or_init(|| {
            super::ItemFacts::builtin()
                .expect("valid pinned item facts")
                .tag("minecraft:decorated_pot_sherds")
                .expect("pinned decorated-pot tag")
        }))
    }

    /// Tests the pinned food tag using its admitted numeric bit.
    pub fn is_food(&self) -> bool {
        static TAG: std::sync::OnceLock<ItemTag> = std::sync::OnceLock::new();
        self.tags.contains(*TAG.get_or_init(|| {
            super::ItemFacts::builtin()
                .expect("valid pinned item facts")
                .tag("minecraft:is_food")
                .expect("pinned food tag")
        }))
    }

    /// Reads the shared leather tag without guessing a material from its identifier.
    pub fn is_leather(&self) -> bool {
        static TAG: std::sync::OnceLock<ItemTag> = std::sync::OnceLock::new();
        self.armour_material == Some(ArmourMaterial::Leather)
            || self.tags.contains(*TAG.get_or_init(|| {
                super::ItemFacts::builtin()
                    .expect("valid pinned item facts")
                    .tag("minecraft:leather_tier")
                    .expect("pinned leather tag")
            }))
    }

    /// Resolves armour material from admitted facts independently of selected artwork.
    pub fn armor_material(&self) -> Option<ArmourMaterial> {
        if self.is_leather() {
            Some(ArmourMaterial::Leather)
        } else {
            self.armour_material
                .or_else(|| self.tier.and_then(ArmourMaterial::from_tier))
        }
    }

    /// The material of an item worn as player armour or an animal's armour, `None` for
    /// tools and weapons that merely share a tier.
    pub fn equipment_material(&self) -> Option<ArmourMaterial> {
        if self.armour_slot.is_some() || self.armour_material.is_some() {
            self.armor_material()
        } else {
            None
        }
    }

    /// Melee damage a vanilla weapon or tool adds to the player's base attack of 1, `None` for
    /// other items and unknown materials.
    pub fn attack_damage(&self) -> Option<u32> {
        let wooden = match self.traits {
            traits if traits.contains(ItemTraits::TRIDENT) => return Some(8),
            traits if traits.contains(ItemTraits::MACE) => return Some(5),
            traits if traits.contains(ItemTraits::SWORD) => 4,
            traits if traits.contains(ItemTraits::AXE) => 3,
            traits if traits.contains(ItemTraits::PICKAXE) => 2,
            traits if traits.contains(ItemTraits::HOE) => 2,
            traits if traits.contains(ItemTraits::SPEAR) => 1,
            traits if traits.contains(ItemTraits::SHOVEL) => 1,
            _ => return None,
        };
        let material = match self.tier? {
            ItemTier::Wood | ItemTier::Gold => 0,
            ItemTier::Stone | ItemTier::Copper => 1,
            ItemTier::Iron => 2,
            ItemTier::Diamond => 3,
            ItemTier::Netherite => 4,
        };
        Some(wooden + material)
    }

    /// Armour points for player equipment and horse, nautilus and wolf armour.
    /// `identifier` is this fact's own item; wolf armour has no material to look up.
    pub fn equipment_protection(&self, identifier: &str) -> Option<u32> {
        if identifier == WOLF_ARMOR_IDENTIFIER {
            return Some(11);
        }
        if self.armour_slot.is_none()
            && let Some(material) = self.armour_material
        {
            return Some(material.mount_protection());
        }
        self.armour.protection()
    }

    /// Preserves the native armour texture order; unresolved materials use slot zero.
    pub fn armor_texture_index(&self) -> u8 {
        self.armor_material()
            .map_or(0, ArmourMaterial::texture_index)
    }

    /// Tests an exact retail material or an admitted repair tag without parsing names.
    pub fn repairs_with(&self, material: &Self, retail_id: Option<i32>) -> bool {
        match self.repair {
            Some(ItemRepairMaterial::Item(id)) => retail_id == Some(id),
            Some(ItemRepairMaterial::Tag(index)) => material.tags.contains(ItemTag(index)),
            None => false,
        }
    }
}

impl Default for ItemFact {
    /// Unknown facts grant no equipment or predicted behavior.
    fn default() -> Self {
        Self {
            traits: ItemTraits::default(),
            roles: ContainerRoles::default(),
            beacon_payment_key: None,
            book_editable: None,
            potion_form: None,
            provisional_traits: ItemTraits::default(),
            provisional_roles: ContainerRoles::default(),
            tags: ItemTagSet::default(),
            armour: ItemArmour::Unresolved,
            armour_slot: None,
            tier: None,
            armour_material: None,
            repair: None,
            repair_provisional: false,
            durability: ItemDurability::Unresolved,
            fuel: ItemFuel::Unresolved,
            grip: ItemGrip::Unresolved,
            glint: ItemGlint::Unresolved,
            max_stack_size: None,
            allow_off_hand: None,
            offhand_provisional: false,
            use_profile: None,
            use_animation: None,
            use_duration_ticks: None,
        }
    }
}

/// One independently pinned item identity and its compiled facts.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ItemFactRecord {
    pub network_id: i32,
    pub identifier: Box<str>,
    pub fact: ItemFact,
}

/// Facts contributed by a declared tag, including server-defined items.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ItemTagDefinition {
    pub name: Box<str>,
    pub traits: ItemTraits,
    pub roles: ContainerRoles,
    pub provisional_traits: ItemTraits,
    pub provisional_roles: ContainerRoles,
    pub tier: Option<ItemTier>,
    pub repair: Option<ItemRepairMaterial>,
    pub repair_provisional: bool,
}

/// The deterministic payload shared by the compiler and bounded runtime decoder.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ItemFactsPayload {
    pub protocol: u32,
    pub retail_sha256: [u8; 32],
    pub tags: Box<[ItemTagDefinition]>,
    pub profiles: Box<[ItemUseProfile]>,
    pub records: Box<[ItemFactRecord]>,
}

#[cfg(test)]
mod presentation_tests {
    use super::*;

    #[test]
    fn facts_migration_compiled_item_forms_preserve_exact_retail_membership() {
        let facts = super::super::ItemFacts::builtin().unwrap();
        assert!(
            facts.by_identifier(WRITTEN_BOOK_IDENTIFIER).is_none(),
            "move the read-only book compatibility fact into the retail rules"
        );
        assert_eq!(facts.book_editable(WRITTEN_BOOK_IDENTIFIER), Some(false));
        assert_eq!(facts.book_editable("fixture:written_book"), None);

        let food_members: std::collections::BTreeSet<_> =
            include_str!("../../../protocol/data/item_tags_native.tsv")
                .lines()
                .find_map(|row| {
                    row.split_once('\t')
                        .filter(|(tag, _)| *tag == "minecraft:is_food")
                })
                .expect("pinned food tag")
                .1
                .split_whitespace()
                .collect();
        for record in &facts.payload().records {
            let expected_book = match record.identifier.as_ref() {
                "minecraft:writable_book" => Some(true),
                "minecraft:written_book" => Some(false),
                _ => None,
            };
            let expected_potion = match record.identifier.as_ref() {
                "minecraft:potion" => Some(PotionForm::Drinkable),
                "minecraft:splash_potion" => Some(PotionForm::Splash),
                "minecraft:lingering_potion" => Some(PotionForm::Lingering),
                _ => None,
            };
            assert_eq!(
                record.fact.book_editable, expected_book,
                "{}",
                record.identifier
            );
            assert_eq!(
                record.fact.potion_form, expected_potion,
                "{}",
                record.identifier
            );
            assert_eq!(
                record.fact.is_food(),
                food_members.contains(record.identifier.as_ref()),
                "{}",
                record.identifier
            );
            assert_eq!(
                record.fact.roles.contains(ContainerRoles::LOOM_BANNER),
                record.identifier.as_ref() == "minecraft:banner"
            );
        }
    }

    /// A misspelled identity would silently clear the text its item should set.
    #[test]
    fn native_interact_text_names_only_pinned_items() {
        let facts = super::super::ItemFacts::builtin().unwrap();
        let taking: std::collections::BTreeSet<_> = facts
            .payload()
            .records
            .iter()
            .filter_map(|record| {
                Some((
                    record.identifier.as_ref(),
                    super::native_interact_text(&record.identifier)?,
                ))
            })
            .collect();
        assert_eq!(
            taking,
            [
                ("minecraft:carrot_on_a_stick", false),
                ("minecraft:empty_map", true),
                ("minecraft:fishing_rod", true),
                ("minecraft:warped_fungus_on_a_stick", false),
                ("minecraft:writable_book", true),
            ]
            .into()
        );
        assert_eq!(
            super::native_interact_text(WRITTEN_BOOK_IDENTIFIER),
            Some(true)
        );
        assert_eq!(super::native_interact_text("fixture:writable_book"), None);
    }

    #[test]
    fn boat_items_match_the_native_boat_tag() {
        let facts = super::super::ItemFacts::builtin().unwrap();
        let tag = facts.tag("minecraft:boat").expect("pinned boat tag");
        for record in &facts.payload().records {
            assert_eq!(
                is_boat_item(&record.identifier),
                record.fact.tags.contains(tag),
                "{}",
                record.identifier
            );
        }
        assert!(!is_boat_item("fixture:oak_boat"));
    }
}

#[cfg(test)]
mod equipment_tests {
    use super::*;

    fn material(identifier: &str) -> Option<ArmourMaterial> {
        super::super::ItemFacts::builtin()
            .unwrap()
            .by_identifier(identifier)?
            .equipment_material()
    }

    fn attack_damage(identifier: &str) -> Option<u32> {
        super::super::ItemFacts::builtin()
            .unwrap()
            .by_identifier(identifier)?
            .attack_damage()
    }

    /// Bedrock's per-material melee table, minus the player's base attack of 1.
    #[test]
    fn tools_and_weapons_add_their_bedrock_damage_by_material() {
        let tiers = [
            ("wooden", [4, 3, 1, 2, 1, 2]),
            ("golden", [4, 3, 1, 2, 1, 2]),
            ("stone", [5, 4, 2, 3, 2, 3]),
            ("copper", [5, 4, 2, 3, 2, 3]),
            ("iron", [6, 5, 3, 4, 3, 4]),
            ("diamond", [7, 6, 4, 5, 4, 5]),
            ("netherite", [8, 7, 5, 6, 5, 6]),
        ];
        let families = ["sword", "axe", "spear", "pickaxe", "shovel", "hoe"];
        for (tier, expected) in tiers {
            for (family, expected) in families.iter().zip(expected) {
                let identifier = format!("minecraft:{tier}_{family}");
                assert_eq!(attack_damage(&identifier), Some(expected), "{identifier}");
            }
        }
        assert_eq!(attack_damage("minecraft:trident"), Some(8));
        assert_eq!(attack_damage("minecraft:mace"), Some(5));
    }

    #[test]
    fn other_items_add_no_attack_damage() {
        for identifier in [
            "minecraft:stick",
            "minecraft:bow",
            "minecraft:shears",
            "minecraft:iron_helmet",
            "minecraft:fishing_rod",
        ] {
            assert_eq!(attack_damage(identifier), None, "{identifier}");
        }
    }

    #[test]
    fn toughness_and_knockback_resistance_follow_the_material() {
        for (material, toughness, knockback) in [
            (ArmourMaterial::Leather, 0, 0),
            (ArmourMaterial::Iron, 0, 0),
            (ArmourMaterial::Gold, 0, 0),
            (ArmourMaterial::Copper, 0, 0),
            (ArmourMaterial::Diamond, 2, 0),
            (ArmourMaterial::Netherite, 3, 1),
        ] {
            assert_eq!(
                material.toughness_and_knockback_resistance(),
                (toughness, knockback),
                "{material:?}"
            );
        }
    }

    #[test]
    fn equipment_material_covers_worn_armour_and_mount_armour_but_not_tools() {
        for (identifier, expected) in [
            ("minecraft:diamond_helmet", ArmourMaterial::Diamond),
            ("minecraft:netherite_boots", ArmourMaterial::Netherite),
            ("minecraft:diamond_horse_armor", ArmourMaterial::Diamond),
            ("minecraft:netherite_horse_armor", ArmourMaterial::Netherite),
            ("minecraft:diamond_nautilus_armor", ArmourMaterial::Diamond),
            (
                "minecraft:netherite_nautilus_armor",
                ArmourMaterial::Netherite,
            ),
        ] {
            assert_eq!(material(identifier), Some(expected), "{identifier}");
        }
        for identifier in ["minecraft:diamond_sword", "minecraft:netherite_pickaxe"] {
            assert_eq!(material(identifier), None, "{identifier}");
        }
    }
}

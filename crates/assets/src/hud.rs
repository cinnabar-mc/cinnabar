use sha2::{Digest, Sha256};
use thiserror::Error;

pub const HUD_CARRIER_MAGIC: [u8; 8] = *b"MCBEHUD1";
pub const HUD_CARRIER_VERSION: u32 = 5;
/// Hashes the pinned HUD manifest once, using the carrier's canonical line endings.
#[must_use]
pub fn hud_source_manifest_sha256() -> [u8; 32] {
    static HASH: std::sync::OnceLock<[u8; 32]> = std::sync::OnceLock::new();
    *HASH.get_or_init(|| {
        crate::canonical_source_manifest_sha256(include_bytes!(
            "../../../assets/hud-source-v2259.json"
        ))
    })
}

pub const MAX_HUD_TEXTURE_BYTES: usize = 4 * 1024 * 1024;
const HEADER_BYTES: usize = 80;
const DESCRIPTOR_BYTES: usize = 96;
const HASH_BYTES: usize = 32;
const MAX_SOURCE_BYTES: usize = 1024 * 1024;
// The widest carried texture is the classic-sheet 182x5 bar strip.
const MAX_TEXTURE_SIDE: u32 = 256;
/// Native dimensions of the classic icons sheet, before resource-pack scaling.
pub const HUD_ICONS_SHEET_SIZE: [u32; 2] = [256, 256];

#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
#[repr(u32)]
pub enum HudTextureRole {
    HeartBackground = 0,
    HeartFull = 1,
    HeartHalf = 2,
    HungerBackground = 3,
    HungerFull = 4,
    HungerHalf = 5,
    ArmorEmpty = 6,
    ArmorFull = 7,
    ArmorHalf = 8,
    BubbleFull = 9,
    BubbleEmpty = 10,
    Hotbar0 = 11,
    Hotbar1 = 12,
    Hotbar2 = 13,
    Hotbar3 = 14,
    Hotbar4 = 15,
    Hotbar5 = 16,
    Hotbar6 = 17,
    Hotbar7 = 18,
    Hotbar8 = 19,
    SelectedHotbarSlot = 20,
    HotbarStartCap = 21,
    HotbarEndCap = 22,
    BossProgressEmpty = 23,
    BossProgressFilled = 24,
    ExperienceBarEmpty = 25,
    ExperienceBarFull = 26,
    Crosshair = 27,
    HeartFlashFull = 28,
    HeartFlashHalf = 29,
    AbsorptionHeartFull = 30,
    AbsorptionHeartHalf = 31,
    PoisonHeartFull = 32,
    PoisonHeartHalf = 33,
    PoisonHeartFlashFull = 34,
    PoisonHeartFlashHalf = 35,
    WitherHeartFull = 36,
    WitherHeartHalf = 37,
    WitherHeartFlashFull = 38,
    WitherHeartFlashHalf = 39,
    FreezeHeartFull = 40,
    FreezeHeartHalf = 41,
    FreezeHeartFlashFull = 42,
    FreezeHeartFlashHalf = 43,
    HungerEffectBackground = 44,
    HungerEffectFull = 45,
    HungerEffectHalf = 46,
    MountHeartFull = 47,
    MountHeartHalf = 48,
    BubblePop = 49,
    MountJumpBackground = 50,
    MountJumpProgress = 51,
    ExperienceBarBackground182 = 52,
    ExperienceBarProgress182 = 53,
    EffectBackground = 54,
    EffectBackgroundAmbient = 55,
    EffectIconSpeed = 56,
    EffectIconSlowness = 57,
    EffectIconHaste = 58,
    EffectIconMiningFatigue = 59,
    EffectIconStrength = 60,
    EffectIconJumpBoost = 61,
    EffectIconNausea = 62,
    EffectIconRegeneration = 63,
    EffectIconResistance = 64,
    EffectIconFireResistance = 65,
    EffectIconWaterBreathing = 66,
    EffectIconInvisibility = 67,
    EffectIconBlindness = 68,
    EffectIconNightVision = 69,
    EffectIconHunger = 70,
    EffectIconWeakness = 71,
    EffectIconPoison = 72,
    EffectIconWither = 73,
    EffectIconHealthBoost = 74,
    EffectIconAbsorption = 75,
    EffectIconLevitation = 76,
    EffectIconConduitPower = 77,
    EffectIconSlowFalling = 78,
    EffectIconBadOmen = 79,
    EffectIconVillageHero = 80,
    EffectIconDarkness = 81,
    EffectIconTrialOmen = 82,
    EffectIconWindCharged = 83,
    EffectIconWeaving = 84,
    EffectIconOozing = 85,
    EffectIconInfested = 86,
    EffectIconRaidOmen = 87,
    EffectIconBreathOfTheNautilus = 88,
}

impl HudTextureRole {
    /// Classic sheet used by the crosshair and bars, and by packs without separate status icons.
    pub const ICONS_SHEET: &str = "textures/gui/icons.png";

    /// Status sprite origins on the classic icons sheet, in unscaled pixels.
    /// The carrier still takes each sprite from its individual UI texture.
    pub const STATUS_ICONS: [(Self, [u32; 2]); 9] = [
        (Self::HeartBackground, [16, 0]),
        (Self::HeartFull, [52, 0]),
        (Self::HeartHalf, [61, 0]),
        (Self::ArmorEmpty, [16, 9]),
        (Self::ArmorHalf, [25, 9]),
        (Self::ArmorFull, [34, 9]),
        (Self::HungerBackground, [16, 27]),
        (Self::HungerFull, [52, 27]),
        (Self::HungerHalf, [61, 27]),
    ];

    pub const ALL: [Self; 89] = [
        Self::HeartBackground,
        Self::HeartFull,
        Self::HeartHalf,
        Self::HungerBackground,
        Self::HungerFull,
        Self::HungerHalf,
        Self::ArmorEmpty,
        Self::ArmorFull,
        Self::ArmorHalf,
        Self::BubbleFull,
        Self::BubbleEmpty,
        Self::Hotbar0,
        Self::Hotbar1,
        Self::Hotbar2,
        Self::Hotbar3,
        Self::Hotbar4,
        Self::Hotbar5,
        Self::Hotbar6,
        Self::Hotbar7,
        Self::Hotbar8,
        Self::SelectedHotbarSlot,
        Self::HotbarStartCap,
        Self::HotbarEndCap,
        Self::BossProgressEmpty,
        Self::BossProgressFilled,
        Self::ExperienceBarEmpty,
        Self::ExperienceBarFull,
        Self::Crosshair,
        Self::HeartFlashFull,
        Self::HeartFlashHalf,
        Self::AbsorptionHeartFull,
        Self::AbsorptionHeartHalf,
        Self::PoisonHeartFull,
        Self::PoisonHeartHalf,
        Self::PoisonHeartFlashFull,
        Self::PoisonHeartFlashHalf,
        Self::WitherHeartFull,
        Self::WitherHeartHalf,
        Self::WitherHeartFlashFull,
        Self::WitherHeartFlashHalf,
        Self::FreezeHeartFull,
        Self::FreezeHeartHalf,
        Self::FreezeHeartFlashFull,
        Self::FreezeHeartFlashHalf,
        Self::HungerEffectBackground,
        Self::HungerEffectFull,
        Self::HungerEffectHalf,
        Self::MountHeartFull,
        Self::MountHeartHalf,
        Self::BubblePop,
        Self::MountJumpBackground,
        Self::MountJumpProgress,
        Self::ExperienceBarBackground182,
        Self::ExperienceBarProgress182,
        Self::EffectBackground,
        Self::EffectBackgroundAmbient,
        Self::EffectIconSpeed,
        Self::EffectIconSlowness,
        Self::EffectIconHaste,
        Self::EffectIconMiningFatigue,
        Self::EffectIconStrength,
        Self::EffectIconJumpBoost,
        Self::EffectIconNausea,
        Self::EffectIconRegeneration,
        Self::EffectIconResistance,
        Self::EffectIconFireResistance,
        Self::EffectIconWaterBreathing,
        Self::EffectIconInvisibility,
        Self::EffectIconBlindness,
        Self::EffectIconNightVision,
        Self::EffectIconHunger,
        Self::EffectIconWeakness,
        Self::EffectIconPoison,
        Self::EffectIconWither,
        Self::EffectIconHealthBoost,
        Self::EffectIconAbsorption,
        Self::EffectIconLevitation,
        Self::EffectIconConduitPower,
        Self::EffectIconSlowFalling,
        Self::EffectIconBadOmen,
        Self::EffectIconVillageHero,
        Self::EffectIconDarkness,
        Self::EffectIconTrialOmen,
        Self::EffectIconWindCharged,
        Self::EffectIconWeaving,
        Self::EffectIconOozing,
        Self::EffectIconInfested,
        Self::EffectIconRaidOmen,
        Self::EffectIconBreathOfTheNautilus,
    ];

    /// The classic `textures/gui/gui.png` sheet containing the hotbar background and selector.
    pub const GUI_SHEET: &str = "textures/gui/gui.png";
    /// Native dimensions of the classic GUI widgets sheet, before resource-pack scaling.
    pub const GUI_SHEET_SIZE: [u32; 2] = [256, 256];

    /// Vanilla hotbar sprite roles controlled by the custom pack hotbar toggle.
    pub const HOTBAR_ROLES: [Self; 12] = [
        Self::Hotbar0,
        Self::Hotbar1,
        Self::Hotbar2,
        Self::Hotbar3,
        Self::Hotbar4,
        Self::Hotbar5,
        Self::Hotbar6,
        Self::Hotbar7,
        Self::Hotbar8,
        Self::SelectedHotbarSlot,
        Self::HotbarStartCap,
        Self::HotbarEndCap,
    ];

    /// Resolves the hotbar role for an extensionless JSON-UI texture `key`, if any.
    #[must_use]
    pub fn from_hotbar_texture_key(key: &str) -> Option<Self> {
        Self::HOTBAR_ROLES.into_iter().find(|role| {
            let path = role.source_path();
            path.strip_suffix(".png")
                .unwrap_or(path)
                .eq_ignore_ascii_case(key)
        })
    }

    /// Whether `key` (extensionless JSON-UI texture path) names a vanilla hotbar sprite.
    #[must_use]
    pub fn is_hotbar_texture_key(key: &str) -> bool {
        Self::from_hotbar_texture_key(key).is_some()
    }

    #[must_use]
    pub const fn source_path(self) -> &'static str {
        if let Some(path) = crate::effects::effect_icon_path(self) {
            return path;
        }
        match self {
            Self::HeartBackground => "textures/ui/heart_background.png",
            Self::HeartFull => "textures/ui/heart.png",
            Self::HeartHalf => "textures/ui/heart_half.png",
            Self::HungerBackground => "textures/ui/hunger_background.png",
            Self::HungerFull => "textures/ui/hunger_full.png",
            Self::HungerHalf => "textures/ui/hunger_half.png",
            Self::ArmorEmpty => "textures/ui/armor_empty.png",
            Self::ArmorFull => "textures/ui/armor_full.png",
            Self::ArmorHalf => "textures/ui/armor_half.png",
            Self::BubbleFull => "textures/ui/bubble.png",
            Self::BubbleEmpty => "textures/ui/bubble_empty.png",
            Self::Hotbar0 => "textures/ui/hotbar_0.png",
            Self::Hotbar1 => "textures/ui/hotbar_1.png",
            Self::Hotbar2 => "textures/ui/hotbar_2.png",
            Self::Hotbar3 => "textures/ui/hotbar_3.png",
            Self::Hotbar4 => "textures/ui/hotbar_4.png",
            Self::Hotbar5 => "textures/ui/hotbar_5.png",
            Self::Hotbar6 => "textures/ui/hotbar_6.png",
            Self::Hotbar7 => "textures/ui/hotbar_7.png",
            Self::Hotbar8 => "textures/ui/hotbar_8.png",
            Self::SelectedHotbarSlot => "textures/ui/selected_hotbar_slot.png",
            Self::HotbarStartCap => "textures/ui/hotbar_start_cap.png",
            Self::HotbarEndCap => "textures/ui/hotbar_end_cap.png",
            Self::BossProgressEmpty => "textures/ui/empty_progress_bar.png",
            Self::BossProgressFilled => "textures/ui/filled_progress_bar.png",
            Self::ExperienceBarEmpty => "textures/ui/experiencebarempty.png",
            Self::ExperienceBarFull => "textures/ui/experiencebarfull.png",
            Self::Crosshair
            | Self::MountJumpBackground
            | Self::MountJumpProgress
            | Self::ExperienceBarBackground182
            | Self::ExperienceBarProgress182 => Self::ICONS_SHEET,
            Self::HeartFlashFull => "textures/ui/heart_flash.png",
            Self::HeartFlashHalf => "textures/ui/heart_flash_half.png",
            Self::AbsorptionHeartFull => "textures/ui/absorption_heart.png",
            Self::AbsorptionHeartHalf => "textures/ui/absorption_heart_half.png",
            Self::PoisonHeartFull => "textures/ui/poison_heart.png",
            Self::PoisonHeartHalf => "textures/ui/poison_heart_half.png",
            Self::PoisonHeartFlashFull => "textures/ui/poison_heart_flash.png",
            Self::PoisonHeartFlashHalf => "textures/ui/poison_heart_flash_half.png",
            Self::WitherHeartFull => "textures/ui/wither_heart.png",
            Self::WitherHeartHalf => "textures/ui/wither_heart_half.png",
            Self::WitherHeartFlashFull => "textures/ui/wither_heart_flash.png",
            Self::WitherHeartFlashHalf => "textures/ui/wither_heart_flash_half.png",
            Self::FreezeHeartFull => "textures/ui/freeze_heart.png",
            Self::FreezeHeartHalf => "textures/ui/freeze_heart_half.png",
            Self::FreezeHeartFlashFull => "textures/ui/freeze_heart_flash.png",
            Self::FreezeHeartFlashHalf => "textures/ui/freeze_heart_flash_half.png",
            Self::HungerEffectBackground => "textures/ui/hunger_effect_background.png",
            Self::HungerEffectFull => "textures/ui/hunger_effect_full.png",
            Self::HungerEffectHalf => "textures/ui/hunger_effect_half.png",
            Self::MountHeartFull => "textures/ui/horse_heart.png",
            Self::MountHeartHalf => "textures/ui/horse_heart_half.png",
            Self::BubblePop => "textures/ui/bubble_pop.png",
            Self::EffectBackground => "textures/ui/hud_mob_effect_background.png",
            Self::EffectBackgroundAmbient => "textures/ui/hud_mob_ambient_effect_background.png",
            _ => panic!("effect icon has no descriptor"),
        }
    }

    /// The pinned `[x, y, width, height]` region within [`Self::source_path`]
    /// for roles cropped out of the classic icons sheet. The crosshair sits at
    /// the sheet origin; the two 182x5 experience-bar strips and the two
    /// mount-jump strips occupy rows 64/69 and 84/89 respectively.
    #[must_use]
    pub const fn source_crop(self) -> Option<[u32; 4]> {
        match self {
            Self::Crosshair => Some([0, 0, 15, 15]),
            Self::ExperienceBarBackground182 => Some([0, 64, 182, 5]),
            Self::ExperienceBarProgress182 => Some([0, 69, 182, 5]),
            Self::MountJumpBackground => Some([0, 84, 182, 5]),
            Self::MountJumpProgress => Some([0, 89, 182, 5]),
            _ => None,
        }
    }

    /// The pinned `[x, y, width, height]` region within [`Self::GUI_SHEET`]
    /// in 256x256 sheet coordinates for hotbar sprites.
    #[must_use]
    pub const fn gui_sheet_crop(self) -> Option<[u32; 4]> {
        match self {
            Self::HotbarStartCap => Some([0, 0, 1, 22]),
            Self::Hotbar0 => Some([1, 0, 20, 22]),
            Self::Hotbar1 => Some([21, 0, 20, 22]),
            Self::Hotbar2 => Some([41, 0, 20, 22]),
            Self::Hotbar3 => Some([61, 0, 20, 22]),
            Self::Hotbar4 => Some([81, 0, 20, 22]),
            Self::Hotbar5 => Some([101, 0, 20, 22]),
            Self::Hotbar6 => Some([121, 0, 20, 22]),
            Self::Hotbar7 => Some([141, 0, 20, 22]),
            Self::Hotbar8 => Some([161, 0, 20, 22]),
            Self::HotbarEndCap => Some([181, 0, 1, 22]),
            Self::SelectedHotbarSlot => Some([0, 22, 24, 24]),
            _ => None,
        }
    }

    #[must_use]
    pub const fn expected_size(self) -> [u32; 2] {
        match self {
            Self::HeartBackground
            | Self::HeartFull
            | Self::HeartHalf
            | Self::HungerBackground
            | Self::HungerFull
            | Self::HungerHalf
            | Self::ArmorEmpty
            | Self::ArmorFull
            | Self::ArmorHalf
            | Self::BubbleFull
            | Self::BubbleEmpty
            | Self::HeartFlashFull
            | Self::HeartFlashHalf
            | Self::AbsorptionHeartFull
            | Self::AbsorptionHeartHalf
            | Self::PoisonHeartFull
            | Self::PoisonHeartHalf
            | Self::PoisonHeartFlashFull
            | Self::PoisonHeartFlashHalf
            | Self::WitherHeartFull
            | Self::WitherHeartHalf
            | Self::WitherHeartFlashFull
            | Self::WitherHeartFlashHalf
            | Self::FreezeHeartFull
            | Self::FreezeHeartHalf
            | Self::FreezeHeartFlashFull
            | Self::FreezeHeartFlashHalf
            | Self::HungerEffectBackground
            | Self::HungerEffectFull
            | Self::HungerEffectHalf
            | Self::MountHeartFull
            | Self::MountHeartHalf
            | Self::BubblePop => [9, 9],
            Self::Hotbar0
            | Self::Hotbar1
            | Self::Hotbar2
            | Self::Hotbar3
            | Self::Hotbar4
            | Self::Hotbar5
            | Self::Hotbar6
            | Self::Hotbar7
            | Self::Hotbar8 => [20, 22],
            Self::SelectedHotbarSlot => [24, 24],
            Self::HotbarStartCap | Self::HotbarEndCap => [1, 22],
            Self::BossProgressEmpty
            | Self::BossProgressFilled
            | Self::ExperienceBarEmpty
            | Self::ExperienceBarFull => [13, 5],
            Self::Crosshair => [15, 15],
            Self::MountJumpBackground
            | Self::MountJumpProgress
            | Self::ExperienceBarBackground182
            | Self::ExperienceBarProgress182 => [182, 5],
            Self::EffectBackground | Self::EffectBackgroundAmbient => [24, 24],
            Self::EffectIconSpeed
            | Self::EffectIconSlowness
            | Self::EffectIconHaste
            | Self::EffectIconMiningFatigue
            | Self::EffectIconStrength
            | Self::EffectIconJumpBoost
            | Self::EffectIconNausea
            | Self::EffectIconRegeneration
            | Self::EffectIconResistance
            | Self::EffectIconFireResistance
            | Self::EffectIconWaterBreathing
            | Self::EffectIconInvisibility
            | Self::EffectIconBlindness
            | Self::EffectIconNightVision
            | Self::EffectIconHunger
            | Self::EffectIconWeakness
            | Self::EffectIconPoison
            | Self::EffectIconWither
            | Self::EffectIconHealthBoost
            | Self::EffectIconAbsorption
            | Self::EffectIconLevitation
            | Self::EffectIconConduitPower
            | Self::EffectIconSlowFalling
            | Self::EffectIconBadOmen
            | Self::EffectIconVillageHero
            | Self::EffectIconDarkness
            | Self::EffectIconTrialOmen
            | Self::EffectIconWindCharged
            | Self::EffectIconWeaving
            | Self::EffectIconOozing
            | Self::EffectIconInfested
            | Self::EffectIconRaidOmen
            | Self::EffectIconBreathOfTheNautilus => [18, 18],
        }
    }

    fn from_u32(value: u32) -> Option<Self> {
        if value < Self::ALL.len() as u32 {
            Self::ALL.get(value as usize).copied()
        } else {
            None
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct HudTexture {
    pub role: HudTextureRole,
    pub source_bytes: u32,
    pub source_sha256: [u8; 32],
    pub pixels_sha256: [u8; 32],
    pub width: u32,
    pub height: u32,
    pub rgba8: Box<[u8]>,
}

pub struct RuntimeHudCatalog {
    source_manifest_sha256: [u8; 32],
    textures: Box<[HudTexture]>,
}

impl RuntimeHudCatalog {
    pub fn decode(bytes: &[u8]) -> Result<Self, HudCatalogError> {
        if bytes.len() < HEADER_BYTES + HASH_BYTES
            || bytes[..8] != HUD_CARRIER_MAGIC
            || read_u32(bytes, 8)? != HUD_CARRIER_VERSION
        {
            return Err(HudCatalogError::Invalid("unsupported HUD carrier header"));
        }
        let count = read_u32(bytes, 12)? as usize;
        let source_manifest_sha256 = read_array::<32>(bytes, 16)?;
        let descriptors_offset = read_usize(bytes, 48)?;
        let payload_offset = read_usize(bytes, 56)?;
        let payload_end = read_usize(bytes, 64)?;
        if count != HudTextureRole::ALL.len()
            || source_manifest_sha256 != hud_source_manifest_sha256()
            || bytes[72..HEADER_BYTES] != [0; 8]
            || descriptors_offset != HEADER_BYTES
            || payload_offset
                != HEADER_BYTES
                    .checked_add(
                        count
                            .checked_mul(DESCRIPTOR_BYTES)
                            .ok_or(HudCatalogError::Invalid("HUD descriptor length overflow"))?,
                    )
                    .ok_or(HudCatalogError::Invalid("HUD descriptor offset overflow"))?
            || payload_end < payload_offset
            || payload_end - payload_offset > MAX_HUD_TEXTURE_BYTES
            || bytes.len()
                != payload_end
                    .checked_add(HASH_BYTES)
                    .ok_or(HudCatalogError::Invalid("HUD carrier length overflow"))?
        {
            return Err(HudCatalogError::Invalid("noncanonical HUD carrier layout"));
        }
        if Sha256::digest(&bytes[..payload_end]).as_slice() != &bytes[payload_end..] {
            return Err(HudCatalogError::Invalid(
                "HUD carrier envelope hash mismatch",
            ));
        }

        let mut expected_payload_offset = payload_offset;
        let mut textures = Vec::with_capacity(count);
        for (index, expected_role) in HudTextureRole::ALL.into_iter().enumerate() {
            let descriptor = descriptors_offset + index * DESCRIPTOR_BYTES;
            let role = HudTextureRole::from_u32(read_u32(bytes, descriptor)?)
                .ok_or(HudCatalogError::Invalid("unknown HUD texture role"))?;
            let width = read_u32(bytes, descriptor + 4)?;
            let height = read_u32(bytes, descriptor + 8)?;
            let source_bytes = read_u32(bytes, descriptor + 12)?;
            let texture_offset = read_usize(bytes, descriptor + 16)?;
            let texture_length = read_usize(bytes, descriptor + 24)?;
            let source_sha256 = read_array::<32>(bytes, descriptor + 32)?;
            let pixels_sha256 = read_array::<32>(bytes, descriptor + 64)?;
            let expected_length = pixel_length(width, height)?;
            if role != expected_role
                || [width, height] != role.expected_size()
                || width > MAX_TEXTURE_SIDE
                || height > MAX_TEXTURE_SIDE
                || source_bytes == 0
                || source_bytes as usize > MAX_SOURCE_BYTES
                || source_sha256 == [0; 32]
                || texture_offset != expected_payload_offset
                || texture_length != expected_length
            {
                return Err(HudCatalogError::Invalid("invalid HUD texture descriptor"));
            }
            let texture_end = texture_offset
                .checked_add(texture_length)
                .filter(|end| *end <= payload_end)
                .ok_or(HudCatalogError::Invalid(
                    "HUD texture payload is out of range",
                ))?;
            // The envelope seals the pixels; their digests are checked when encoding.
            let rgba8 = bytes[texture_offset..texture_end]
                .to_vec()
                .into_boxed_slice();
            textures.push(HudTexture {
                role,
                source_bytes,
                source_sha256,
                pixels_sha256,
                width,
                height,
                rgba8,
            });
            expected_payload_offset = texture_end;
        }
        if expected_payload_offset != payload_end {
            return Err(HudCatalogError::Invalid("trailing HUD texture payload"));
        }
        Ok(Self {
            source_manifest_sha256,
            textures: textures.into_boxed_slice(),
        })
    }

    #[must_use]
    pub const fn source_manifest_sha256(&self) -> [u8; 32] {
        self.source_manifest_sha256
    }

    #[must_use]
    pub fn textures(&self) -> &[HudTexture] {
        &self.textures
    }

    #[must_use]
    pub fn texture(&self, role: HudTextureRole) -> &HudTexture {
        &self.textures[role as usize]
    }
}

#[derive(Debug, Error, Eq, PartialEq)]
pub enum HudCatalogError {
    #[error("invalid HUD texture carrier: {0}")]
    Invalid(&'static str),
}

pub fn encode_hud_catalog(
    source_manifest_sha256: [u8; 32],
    textures: &[HudTexture],
) -> Result<Vec<u8>, HudCatalogError> {
    if source_manifest_sha256 != hud_source_manifest_sha256() {
        return Err(HudCatalogError::Invalid(
            "unreviewed HUD source manifest identity",
        ));
    }
    if textures.len() != HudTextureRole::ALL.len() {
        return Err(HudCatalogError::Invalid("incomplete HUD texture catalog"));
    }
    let payload_offset = HEADER_BYTES
        .checked_add(
            textures
                .len()
                .checked_mul(DESCRIPTOR_BYTES)
                .ok_or(HudCatalogError::Invalid("HUD descriptor length overflow"))?,
        )
        .ok_or(HudCatalogError::Invalid("HUD descriptor offset overflow"))?;
    let mut payload_bytes = 0usize;
    for (index, texture) in textures.iter().enumerate() {
        validate_texture(texture, HudTextureRole::ALL[index])?;
        payload_bytes = payload_bytes
            .checked_add(texture.rgba8.len())
            .ok_or(HudCatalogError::Invalid("HUD payload length overflow"))?;
    }
    if payload_bytes > MAX_HUD_TEXTURE_BYTES {
        return Err(HudCatalogError::Invalid(
            "HUD texture payload exceeds bound",
        ));
    }
    let payload_end = payload_offset
        .checked_add(payload_bytes)
        .ok_or(HudCatalogError::Invalid("HUD payload offset overflow"))?;
    let mut bytes = vec![0; payload_end];
    bytes[..8].copy_from_slice(&HUD_CARRIER_MAGIC);
    write_u32(&mut bytes, 8, HUD_CARRIER_VERSION);
    write_u32(&mut bytes, 12, textures.len() as u32);
    bytes[16..48].copy_from_slice(&source_manifest_sha256);
    write_u64(&mut bytes, 48, HEADER_BYTES as u64);
    write_u64(&mut bytes, 56, payload_offset as u64);
    write_u64(&mut bytes, 64, payload_end as u64);

    let mut texture_offset = payload_offset;
    for (index, texture) in textures.iter().enumerate() {
        validate_texture(texture, HudTextureRole::ALL[index])?;
        let descriptor = HEADER_BYTES + index * DESCRIPTOR_BYTES;
        write_u32(&mut bytes, descriptor, texture.role as u32);
        write_u32(&mut bytes, descriptor + 4, texture.width);
        write_u32(&mut bytes, descriptor + 8, texture.height);
        write_u32(&mut bytes, descriptor + 12, texture.source_bytes);
        write_u64(&mut bytes, descriptor + 16, texture_offset as u64);
        write_u64(&mut bytes, descriptor + 24, texture.rgba8.len() as u64);
        bytes[descriptor + 32..descriptor + 64].copy_from_slice(&texture.source_sha256);
        bytes[descriptor + 64..descriptor + 96].copy_from_slice(&texture.pixels_sha256);
        let end = texture_offset
            .checked_add(texture.rgba8.len())
            .ok_or(HudCatalogError::Invalid("HUD payload offset overflow"))?;
        bytes[texture_offset..end].copy_from_slice(&texture.rgba8);
        texture_offset = end;
    }
    let digest = Sha256::digest(&bytes);
    bytes.extend_from_slice(&digest);
    Ok(bytes)
}

fn validate_texture(
    texture: &HudTexture,
    expected_role: HudTextureRole,
) -> Result<(), HudCatalogError> {
    if texture.role != expected_role
        || [texture.width, texture.height] != expected_role.expected_size()
        || texture.width > MAX_TEXTURE_SIDE
        || texture.height > MAX_TEXTURE_SIDE
        || texture.source_bytes == 0
        || texture.source_bytes as usize > MAX_SOURCE_BYTES
        || texture.source_sha256 == [0; 32]
        || texture.rgba8.len() != pixel_length(texture.width, texture.height)?
        || Sha256::digest(&texture.rgba8).as_slice() != texture.pixels_sha256
    {
        return Err(HudCatalogError::Invalid("invalid HUD texture"));
    }
    Ok(())
}

fn pixel_length(width: u32, height: u32) -> Result<usize, HudCatalogError> {
    (width as usize)
        .checked_mul(height as usize)
        .and_then(|pixels| pixels.checked_mul(4))
        .ok_or(HudCatalogError::Invalid("HUD pixel length overflow"))
}

fn read_u32(bytes: &[u8], offset: usize) -> Result<u32, HudCatalogError> {
    Ok(u32::from_le_bytes(read_array(bytes, offset)?))
}

fn read_usize(bytes: &[u8], offset: usize) -> Result<usize, HudCatalogError> {
    usize::try_from(u64::from_le_bytes(read_array(bytes, offset)?))
        .map_err(|_| HudCatalogError::Invalid("HUD carrier offset exceeds platform"))
}

fn read_array<const N: usize>(bytes: &[u8], offset: usize) -> Result<[u8; N], HudCatalogError> {
    bytes
        .get(
            offset
                ..offset
                    .checked_add(N)
                    .ok_or(HudCatalogError::Invalid("HUD carrier field overflow"))?,
        )
        .ok_or(HudCatalogError::Invalid("truncated HUD carrier field"))?
        .try_into()
        .map_err(|_| HudCatalogError::Invalid("invalid HUD carrier field"))
}

fn write_u32(bytes: &mut [u8], offset: usize, value: u32) {
    bytes[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
}

fn write_u64(bytes: &mut [u8], offset: usize, value: u64) {
    bytes[offset..offset + 8].copy_from_slice(&value.to_le_bytes());
}

#[cfg(test)]
mod tests {
    use super::HudTextureRole;

    #[test]
    fn hotbar_roles_match_hud_texture_registry() {
        for role in HudTextureRole::ALL {
            let path = role.source_path();
            let expected = path.starts_with("textures/ui/hotbar_")
                || path == "textures/ui/selected_hotbar_slot.png";
            assert_eq!(
                HudTextureRole::HOTBAR_ROLES.contains(&role),
                expected,
                "{role:?} ({path})"
            );
            let key = path.strip_suffix(".png").unwrap_or(path);
            assert_eq!(
                HudTextureRole::is_hotbar_texture_key(key),
                expected,
                "{key}"
            );
        }
        assert!(!HudTextureRole::is_hotbar_texture_key("textures/ui/heart"));
        assert_eq!(
            HudTextureRole::from_hotbar_texture_key("textures/UI/hotbar_0"),
            Some(HudTextureRole::Hotbar0)
        );
        assert!(HudTextureRole::is_hotbar_texture_key(
            "TEXTURES/UI/Selected_Hotbar_Slot"
        ));
        assert!(!HudTextureRole::is_hotbar_texture_key("textures/UI/heart"));
        assert_eq!(
            HudTextureRole::HotbarStartCap.gui_sheet_crop(),
            Some([0, 0, 1, 22])
        );
        assert_eq!(
            HudTextureRole::Hotbar0.gui_sheet_crop(),
            Some([1, 0, 20, 22])
        );
        assert_eq!(
            HudTextureRole::Hotbar8.gui_sheet_crop(),
            Some([161, 0, 20, 22])
        );
        assert_eq!(
            HudTextureRole::HotbarEndCap.gui_sheet_crop(),
            Some([181, 0, 1, 22])
        );
        assert_eq!(
            HudTextureRole::SelectedHotbarSlot.gui_sheet_crop(),
            Some([0, 22, 24, 24])
        );
        assert!(HudTextureRole::HeartFull.gui_sheet_crop().is_none());
    }
}

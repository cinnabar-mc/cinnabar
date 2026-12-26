//! OreUI artwork is decoded once at runtime from the shipped original images.

pub mod dimensions;
mod packing;
pub mod panorama;
mod shipped;

use std::{
    collections::HashMap,
    fs::File,
    io::Read,
    path::Path,
    sync::{Arc, OnceLock},
};

/// Width of a packed OreUI page, and its height before unused rows are cut.
pub const OREUI_PAGE_SIDE: u32 = 1024;
const MAX_IMAGE_SIDE: u32 = render_model::MAX_UI_TEXTURE_SIDE;
pub const WORLD_CATEGORY_ICONS: [&str; 7] = [
    "assets/general-icon.png",
    "assets/advanced-icon.png",
    "assets/multiplayer-icon.png",
    "assets/cheats-icon.png",
    "assets/resource-packs-icon.png",
    "assets/behaviour-packs-icon.png",
    "assets/experimental-features-icon.png",
];
pub(crate) const HARDCORE_ICON: &str = "assets/hardcore-heart-engraved.png";
/// Loading frames shared by menus and profile cards.
pub(crate) const LOADING_ANIMATION: &str = "assets/animation.gif";
pub(crate) const SWITCH_ON_IMAGE: &str = "assets/onImage.png";
pub(crate) const SWITCH_OFF_IMAGE: &str = "assets/offImage.png";
pub(crate) const CHEVRON_LEFT_IMAGE: &str = "assets/chevron-left@0.5x.icon.png";
pub(crate) const CHEVRON_UP_IMAGE: &str = "assets/chevron-up@0.5x.icon.png";
pub(crate) const CHEVRON_DOWN_IMAGE: &str = "assets/chevron-down@0.5x.icon.png";
pub(crate) const BASE_PACK_IMAGE: &str = "assets/minecraft-texture-pack.png";
pub(crate) const MISSING_PACK_IMAGE: &str = "assets/missing-pack-icon.png";
pub const OVERWORLD_BLOCK_IMAGE: &str = "assets/grass_block.png";
pub const SETTINGS_ICON_HIGHLIGHT_IMAGE: &str = "assets/icon-highlight-spritesheet.png";
/// Servers status artwork: low, medium, high and pending ping.
pub const SERVER_PING_IMAGES: [&str; 4] = [
    "assets/pingGreen.png",
    "assets/pingYellow.png",
    "assets/pingRed.png",
    "assets/pingAnimation.png",
];
pub(crate) const SERVER_PLAYERS_IMAGE: &str = "assets/player-online-icon.png";
pub(crate) const SERVER_ADD_IMAGE: &str = "assets/plus@1x.icon.png";
/// Play-tab artwork in Worlds, Realms, Servers order.
pub const PLAY_TAB_ICONS: [&str; 3] = [
    "assets/UI_Menu_WorldsTab.png",
    "assets/UI_Menu_RealmsTab.png",
    "assets/UI_Menu_ServerTab.png",
];
/// Inbox category images, in sidebar order.
pub const INBOX_ICONS: [&str; 4] = [
    "assets/News.png",
    "assets/Realms.png",
    "assets/Invites.png",
    "assets/Feedback.png",
];

/// Empty-message illustrations, in the same order as the category icons.
pub const INBOX_EMPTY_IMAGES: [&str; 4] = [
    "assets/Inbox_NoNews.png",
    "assets/Inbox_NoRealmsNews.png",
    "assets/Inbox_NoInvites.png",
    "assets/Inbox_NoFeedback.png",
];

const _: () = assert!(INBOX_ICONS.len() == launcher::menu::inbox::CATEGORIES.len());
const _: () = assert!(INBOX_EMPTY_IMAGES.len() == INBOX_ICONS.len());

/// Settings category art.
pub(crate) const SETTINGS_ICONS: [&str; 12] = [
    "assets/accessibility.png",
    "assets/keyboard-mouse.png",
    "assets/controls.png",
    "assets/touch.png",
    "assets/work-bench.png",
    "assets/painting.png",
    "assets/sound-block.png",
    "assets/account.png",
    "assets/chest.png",
    "assets/storage.png",
    "assets/language.png",
    "assets/command-block.png",
];

/// Profile statistic icons in display order.
pub(crate) const PROFILE_STAT_ICONS: [&str; 4] = [
    "assets/IconClockGrey.png",
    "assets/IconPickaxeGrey.png",
    "assets/IconSwordGrey.png",
    "assets/IconBootsGrey.png",
];
/// Art for empty and failed profile views.
pub(crate) const PROFILE_ERRORS: [&str; 3] = [
    "assets/nothing_to_see.png",
    "assets/generic_error.png",
    "assets/connection_error.png",
];
/// Profile overview icons in row order.
pub(crate) const PROFILE_SUMMARY_ICONS: [&str; 4] = [
    "assets/friends.png",
    "assets/followers.png",
    "assets/gallery.png",
    "assets/achievements.png",
];
/// Gamerscore art shared by Overview and achievement cards.
pub(crate) const PROFILE_GAMERSCORE: &str = "assets/gamerscore_icon.png";
/// Action masks in back, close, search, player, edit, confirm and filter order.
pub(crate) const ACTION_ICONS: [&str; 7] = [
    "assets/arrow-left@0.5x.icon.png",
    "assets/cross@0.5x.icon.png",
    "assets/search@0.5x.icon.png",
    "assets/player@0.5x.icon.png",
    "assets/edit@0.5x.icon.png",
    "assets/checkmark@0.5x.icon.png",
    "assets/filter@0.5x.icon.png",
];
/// Disabled elevated button face.
pub(crate) const BUTTON_DISABLED_IMAGE: &str = "assets/pressable_elevated_disabled.png";
/// Elevated button artwork in default, hovered, focused and pressed order.
pub(crate) const BUTTON_PRIMARY_IMAGES: [&str; 4] = [
    "assets/pressable_elevated_primary_default.png",
    "assets/pressable_elevated_primary_hovered.png",
    "assets/pressable_elevated_primary_focused.png",
    "assets/pressable_primary_pressed.png",
];
/// Elevated button artwork in default, hovered, focused and pressed order.
pub(crate) const BUTTON_SECONDARY_IMAGES: [&str; 4] = [
    "assets/pressable_elevated_secondary_default.png",
    "assets/pressable_elevated_secondary_hovered.png",
    "assets/pressable_elevated_secondary_focused.png",
    "assets/pressable_secondary_pressed.png",
];
/// Elevated button artwork in default, hovered, focused and pressed order.
pub(crate) const BUTTON_NEUTRAL_IMAGES: [&str; 4] = [
    "assets/pressable_elevated_neutral_default.png",
    "assets/pressable_elevated_neutral_hovered.png",
    "assets/pressable_elevated_neutral_focused.png",
    "assets/pressable_neutral_pressed.png",
];
/// Elevated button artwork in default, hovered, focused and pressed order.
pub(crate) const BUTTON_DESTRUCTIVE_IMAGES: [&str; 4] = [
    "assets/pressable_elevated_destructive_default.png",
    "assets/pressable_elevated_destructive_hovered.png",
    "assets/pressable_elevated_destructive_focused.png",
    "assets/pressable_destructive_pressed.png",
];
/// Play tab faces in default, hovered, pressed, focused and pressed-focused order.
pub const PLAY_TAB_IMAGES: [&str; 5] = [
    "assets/tabBar_neutral_default.png",
    "assets/tabBar_neutral_hovered.png",
    "assets/tabBar_neutral_pressed.png",
    "assets/tabBar_neutral_default_focused.png",
    "assets/tabBar_neutral_pressed_focused.png",
];
/// External-link mask for settings support links.
pub(crate) const EXTERNAL_LINK_ICON: &str = "assets/external-link@0.5x.icon.png";
/// Settings binding reset mask.
pub(crate) const RESET_ICON: &str = "assets/reset@0.5x.icon.png";
/// The artwork generator shares this prefix across sleep animations and stills.
#[cfg(test)]
pub(crate) const SLEEP_ANIMATION_PREFIX: &str = "assets/sleep_";

#[cfg(test)]
const REFERENCED_KEY_GROUPS: &[&[&str]] = &[
    &[
        HARDCORE_ICON,
        LOADING_ANIMATION,
        SWITCH_ON_IMAGE,
        SWITCH_OFF_IMAGE,
        CHEVRON_LEFT_IMAGE,
        CHEVRON_UP_IMAGE,
        CHEVRON_DOWN_IMAGE,
        BASE_PACK_IMAGE,
        MISSING_PACK_IMAGE,
        OVERWORLD_BLOCK_IMAGE,
        SETTINGS_ICON_HIGHLIGHT_IMAGE,
        SERVER_PLAYERS_IMAGE,
        SERVER_ADD_IMAGE,
        PROFILE_GAMERSCORE,
        BUTTON_DISABLED_IMAGE,
        EXTERNAL_LINK_ICON,
        RESET_ICON,
    ],
    &WORLD_CATEGORY_ICONS,
    &SERVER_PING_IMAGES,
    &PLAY_TAB_ICONS,
    &INBOX_ICONS,
    &INBOX_EMPTY_IMAGES,
    &SETTINGS_ICONS,
    &PROFILE_STAT_ICONS,
    &PROFILE_ERRORS,
    &PROFILE_SUMMARY_ICONS,
    &ACTION_ICONS,
    &BUTTON_PRIMARY_IMAGES,
    &BUTTON_SECONDARY_IMAGES,
    &BUTTON_NEUTRAL_IMAGES,
    &BUTTON_DESTRUCTIVE_IMAGES,
    &PLAY_TAB_IMAGES,
];

/// Lists the artwork keys that screens reference directly.
#[cfg(test)]
pub(crate) fn referenced_keys() -> impl Iterator<Item = &'static str> {
    REFERENCED_KEY_GROUPS
        .iter()
        .flat_map(|group| group.iter().copied())
}

/// A sprite keeps its original pixel rectangle on one packed page.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct OreUiSprite {
    pub page: u16,
    pub bounds: [u16; 4],
}

/// Original pixels shared by every presentation instance.
#[derive(Clone, Default)]
pub struct OreUiImages {
    pub pages: Vec<OreUiPage>,
    pub sprites: Arc<HashMap<String, OreUiSprite>>,
    /// Sprite keys and frame durations in milliseconds, in playback order.
    pub loading_frames: Arc<Vec<(String, u32)>>,
    pub animations: Arc<HashMap<String, Vec<(String, u32)>>>,
}

#[derive(Clone)]
pub struct OreUiPage {
    pub dimensions: [u32; 2],
    pub pixels: Arc<[u8]>,
}

static IMAGES: OnceLock<Option<OreUiImages>> = OnceLock::new();

/// Decodes the shipped OreUI artwork in `compiled_dir` once.
pub fn load_optional_oreui_images(compiled_dir: &Path) -> Option<OreUiImages> {
    IMAGES
        .get_or_init(|| {
            let art = shipped::read(compiled_dir).unwrap_or_else(|reason| {
                tracing::warn!("{reason}");
                Vec::new()
            });
            let mut images = pack(art).unwrap_or_else(|reason| {
                tracing::warn!("OreUI artwork unusable ({reason})");
                OreUiImages {
                    pages: Vec::new(),
                    sprites: Default::default(),
                    loading_frames: Default::default(),
                    animations: Default::default(),
                }
            });
            dimensions::install(&mut images);
            (!images.pages.is_empty()).then_some(images)
        })
        .clone()
}

/// The checkout's compiled carriers, for tests that draw shipped artwork.
#[cfg(any(test, feature = "test-support"))]
pub fn checkout_compiled_dir() -> std::path::PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .join(assets::carriers::COMPILED_DIR)
}

/// A decoded GIF frame: width, height, straight RGBA8 pixels and duration in milliseconds.
type AnimationFrame = (u32, u32, Vec<u8>, u32);

/// A decoded image: a still, or animation frames with their own durations.
enum Art {
    Still(u32, u32, Vec<u8>),
    Animation(Vec<AnimationFrame>),
}

/// Packs every image at its original resolution, adding role masks and per-frame keys.
fn pack(art: Vec<(String, Art)>) -> Result<OreUiImages, String> {
    let mut pack = packing::Pages::default();
    let mut sprites = HashMap::new();
    let mut animations = HashMap::new();
    for (key, art) in art {
        match art {
            Art::Still(width, height, pixels) => {
                sprites.insert(key.clone(), pack.insert(&pixels, width, height)?);
                if is_mask(&key) {
                    sprites.insert(
                        format!("@mask/{key}"),
                        pack.insert(&alpha_mask(&pixels), width, height)?,
                    );
                }
            }
            Art::Animation(frames) => {
                let mut animation = Vec::new();
                for (index, (width, height, pixels, millis)) in frames.into_iter().enumerate() {
                    let sprite = pack.insert(&pixels, width, height)?;
                    if index == 0 {
                        sprites.insert(key.clone(), sprite);
                    }
                    let frame = format!("{key}#{index}");
                    sprites.insert(frame.clone(), sprite);
                    animation.push((frame, millis));
                }
                animations.insert(key, animation);
            }
        }
    }
    let loading_frames = animations
        .get(LOADING_ANIMATION)
        .cloned()
        .unwrap_or_default();
    Ok(OreUiImages {
        pages: pack.finish(),
        sprites: Arc::new(sprites),
        loading_frames: Arc::new(loading_frames),
        animations: Arc::new(animations),
    })
}

fn is_mask(key: &str) -> bool {
    key.ends_with(".icon.png") || key == SWITCH_ON_IMAGE || key == SWITCH_OFF_IMAGE
}

fn alpha_mask(pixels: &[u8]) -> Vec<u8> {
    pixels
        .as_chunks::<4>()
        .0
        .iter()
        .flat_map(|pixel| [255, 255, 255, pixel[3]])
        .collect()
}

fn read_bounded(path: &Path, max: u64) -> Result<Vec<u8>, String> {
    let file = File::open(path).map_err(|error| format!("{}: {error}", path.display()))?;
    let mut bytes = Vec::new();
    file.take(max + 1)
        .read_to_end(&mut bytes)
        .map_err(|error| error.to_string())?;
    if bytes.len() as u64 > max {
        return Err(format!("{} is too large", path.display()));
    }
    Ok(bytes)
}

#[cfg(test)]
mod tests;

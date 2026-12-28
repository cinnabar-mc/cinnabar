//! Java-reference gameplay HUD layout.
//!
//! Geometry, ordering, and visibility follow the approved Java
//! Edition 26.2 default-resource presentation, expressed in GUI pixels and
//! scaled by the Java GUI-scale rule. Every value is observable behavior
//! (positions, sizes, timings) recorded from a legally obtained client;
//! Bedrock remains authoritative for all state. Timings that Java derives
//! from internal counters are pinned here as milliseconds and called out as
//! bounded approximations pending the native comparison gallery.

use ui::{SafeArea, UiNode, UiNodeId, UiVisual};

use {
    super::{HudTexturePages, UiPresentationError, UiRuntime, rect},
    ui::IconRef,
};

mod pinned;
mod player;
mod sleep;
mod status_rows;
pub(in crate::ui_runtime) use status_rows::low_hearts_move;
pub(super) use status_rows::{capture as capture_hud_paint, vignette_target};
mod windows;

pub use pinned::{BOSS_TINTS, effect_icon_role};
use pinned::{BOTTOM_STACK_HEIGHT, HOTBAR_WIDTH};
pub use sleep::SleepTimeline;
use ui_screens::inventory_capture::{CraftingFrame, Durability, InventoryIcons, StorageIcons};
pub(super) use windows::{TooltipLine, WindowIcons, WindowText};

/// Frame inputs the layout cannot read from `UiRuntime` alone: camera state
/// plus item facts resolved against the world stream's authoritative item
/// registry immediately before presentation.
#[derive(Clone, Debug, Default)]
pub struct HudFrame {
    /// The crosshair is a first-person-only surface in the reference.
    pub first_person: bool,
    /// Authoritative `(current, maximum)` health of the ridden actor.
    pub mount_health: Option<(f32, f32)>,
    /// Previous mount health while the ridden actor's damage flash is active.
    pub mount_flash: Option<f32>,
    pub hotbar_durability: [Option<f32>; 9],
    pub hotbar_cooldowns: [f32; 9],
    pub offhand_durability: Option<f32>,
    /// Exact stack state published for each occupied hotbar cell this frame.
    pub hotbar_stacks: [Option<protocol::NetworkItemStack>; 9],
    /// Item icons resolved from the authoritative registry this frame.
    pub hotbar_icons: [Option<IconRef>; 9],
    pub inventory_icons: InventoryIcons,
    pub storage_icons: StorageIcons,
    pub crafting: CraftingFrame,
    pub window_icons: WindowIcons,
    pub durability: Durability,
    pub window_text: WindowText,
    pub cursor_icon: Option<IconRef>,
    /// Remaining durability of the presented cursor stack, including server corrections.
    pub cursor_durability: Option<f32>,
    pub armor_icons: [Option<IconRef>; 4],
    pub armor_durability: [Option<f32>; 4],
    pub offhand_icon: Option<IconRef>,
    /// Geometry-rendered offhand carrier; the original icon remains reserved
    /// for the compact hotbar slot.
    pub offhand_viewmodel_icon: Option<IconRef>,
    /// The selected main-hand item rendered in the first-person view. The
    /// world renderer does not yet own an item model, so this is the
    /// nearest-neighbour item carrier used by the compatibility viewmodel.
    pub held_item_icon: Option<IconRef>,
    /// Cached software-rendered 3-D local avatar shown by the personal
    /// inventory screen.
    pub player_preview: Option<IconRef>,
    /// The native HUD hold timer is active. Settings are applied during binding.
    pub paper_doll_visible: bool,
    /// Skin-backed first-person arm carriers. These are separate from the
    /// item atlas so an empty hand still has the same silhouette as the
    /// player's authoritative skin.
    pub left_hand: Option<IconRef>,
    pub right_hand: Option<IconRef>,
    /// The near-camera rig owns the first-person hand, so the CPU hand/item carriers stay undrawn.
    pub hand_rig_active: bool,
    /// Local actor pitch used by the compatibility viewmodel to keep the
    /// hand/item carrier aligned with the camera-facing native path.
    pub viewmodel_pitch_degrees: f32,
    /// Presented name of the selected stack, resolved this frame.
    pub selected_item_name: Option<std::sync::Arc<str>>,
    /// Jump charge in `0.0..=1.0` while riding a jump-capable mount: the
    /// mount jump bar replaces the experience bar for the ride's duration.
    pub mount_jump: Option<f32>,
    /// Melee charge in `0.0..=1.0`. Bedrock exposes no attack-cooldown
    /// state, so the production authority pins this at exactly 1.0 (always
    /// ready); the reference hides the indicator at full charge, so it
    /// draws only for sub-full values.
    pub attack_indicator_charge: Option<f32>,
    /// The local player's floored feet position, sampled only while the position line may show.
    pub player_block: Option<[i32; 3]>,
    /// Rendered camera state used only to project server-supplied locator positions.
    pub locator_view: Option<ui_screens::hud_renderers::LocatorView>,
    /// Whole days since the world began, when the session has a clock.
    pub days_played: Option<f64>,
    /// A held filled map shows the position whatever the world rule says.
    pub holding_filled_map: bool,
    /// Lightning is falling: the bed screen talks of a thunderstorm.
    pub thunderstorm: bool,
    /// The death screen is up: the gameplay HUD and crosshair stay hidden behind it.
    pub death_screen: bool,
    /// The stream's current dimension, which picks the loading backdrop.
    pub dimension: i32,
    pub sleep: SleepTimeline,
    /// Ambient brightness in `0.0..=1.0` around the camera; `None` without a lit world. Only the
    /// vignette reads it, and every published frame checks whether that still draws alike, so
    /// writing it marks nothing changed.
    pub ambient_brightness: Option<f32>,
    pub item_names: std::collections::HashMap<(i32, u32), std::sync::Arc<str>>, // tooltip names
}

impl HudFrame {
    /// Whether the HUD, not the hand rig, draws the first-person hand and item sprites.
    pub(super) fn owns_viewmodel(&self) -> bool {
        self.first_person && !self.hand_rig_active
    }

    /// Shares the HUD binding's model visibility with capture, so hidden modes do no model work.
    pub fn paper_doll_requested(
        &self,
        mode: Option<protocol::PlayerGameMode>,
        settings: &launcher::menu::settings_options::SettingsOptions,
    ) -> bool {
        self.paper_doll_visible
            && mode.is_none_or(protocol::PlayerGameMode::shows_hotbar)
            && settings.value(launcher::menu::settings_options::SettingId::HidePaperdoll) == 0
    }
}

/// Per-frame layout geometry derived from the effective GUI scale. All
/// emitted coordinates are relative to the safe content rect: the retained
/// tree translates root nodes by the safe-area origin during layout.
#[derive(Clone, Copy)]
pub(super) struct HudGeometry {
    /// Logical pixels per GUI pixel.
    pub scale: f32,
    /// Viewport in GUI px, inset by the safe area.
    pub gui_width: f32,
    pub gui_height: f32,
}

impl HudGeometry {
    /// Geometry for a positive, possibly fractional, physical GUI scale.
    pub(super) fn new(
        physical_size: [u32; 2],
        dpi_scale: f32,
        safe_area: SafeArea,
        gui_scale: f32,
    ) -> Option<Self> {
        if physical_size.contains(&0) || !dpi_scale.is_finite() || dpi_scale <= 0.0 {
            return None;
        }
        let scale = gui_scale / dpi_scale;
        let logical_width = physical_size[0] as f32 / dpi_scale;
        let logical_height = physical_size[1] as f32 / dpi_scale;
        let inner_width = logical_width - safe_area.left() - safe_area.right();
        let inner_height = logical_height - safe_area.top() - safe_area.bottom();
        let gui_width = inner_width / scale;
        let gui_height = inner_height / scale;
        // Fail closed when the safe viewport cannot contain the fixed-width
        // hotbar or the fixed-height bottom stack: an inset or short viewport
        // renders no gameplay HUD rather than a clipped one.
        if !(gui_width.is_finite() && gui_height.is_finite())
            || gui_width < HOTBAR_WIDTH
            || gui_height < BOTTOM_STACK_HEIGHT
        {
            return None;
        }
        Some(Self {
            scale,
            gui_width,
            gui_height,
        })
    }

    fn logical(&self, gui: [f32; 2]) -> [f32; 2] {
        [gui[0] * self.scale, gui[1] * self.scale]
    }
}

pub(super) struct HudLayout<'a> {
    pub nodes: &'a mut Vec<UiNode>,
    pub next_id: &'a mut u32,
    pub solid_page: u16,
    pub geometry: HudGeometry,
}

impl HudLayout<'_> {
    /// The Java-styled surfaces outside the engine HUD: the sleep overlay and first-person hands.
    pub(super) fn append(
        &mut self,
        player_runtime: &player_state::PlayerState,
        frame: &HudFrame,
        clock: &super::frame_clock::FrameClock,
    ) -> Result<(), UiPresentationError> {
        self.sleep_overlay(frame, clock)?;
        let mode_allows_hotbar = player_runtime
            .facts
            .player_game_mode()
            .is_none_or(|mode| mode.shows_hotbar());
        if frame.first_person && mode_allows_hotbar {
            self.held_items(frame)?;
        }
        Ok(())
    }

    fn solid_gui(
        &mut self,
        gui: [f32; 2],
        size: [f32; 2],
        color: [u8; 4],
    ) -> Result<(), UiPresentationError> {
        let g = self.geometry;
        let [x, y] = g.logical(gui);
        let node = UiNode::new(
            UiNodeId::new(*self.next_id),
            None,
            rect(x, y, x + size[0] * g.scale, y + size[1] * g.scale)?,
        )
        .with_visual(UiVisual::Solid {
            texture_page: self.solid_page,
            color,
        });
        self.nodes.push(node);
        *self.next_id = self.next_id.saturating_add(1);
        Ok(())
    }
}

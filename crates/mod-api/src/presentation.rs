//! Per-mod limits of the `presentation` interface; the client enforces the same values.

/// Most annotated actors one mod retains through `presentation.set-annotations`.
pub const MAX_ANNOTATIONS: usize = 128;
/// Most actor names one mod replaces.
pub const MAX_DISPLAY_NAMES: usize = MAX_ANNOTATIONS;
/// Most UTF-8 bytes in a replacement name.
pub const MAX_DISPLAY_NAME_BYTES: usize = 64;
/// Shared write allowance for all presentation imports per callback.
pub const MAX_PRESENTATION_WRITES: u32 = 8;
/// Most text spans on one annotation surface.
pub const MAX_ANNOTATION_SPANS: usize = 4;
/// Most UTF-8 bytes in one annotation span.
pub const MAX_ANNOTATION_SPAN_BYTES: usize = 32;
/// Most rules one mod retains through `presentation.set-nametag-rules`.
pub const MAX_NAMETAG_RULES: usize = 128;
/// Most rules one mod retains through `presentation.set-actor-tints`.
pub const MAX_TINT_RULES: usize = 128;
/// Most tooltip lines one mod retains, across every item.
pub const MAX_TOOLTIP_LINES: usize = 256;
/// Most dropped-item identifiers one mod scales.
pub const MAX_ITEM_SCALES: usize = 64;
/// Bounds of `presentation.item-scale.scale`.
pub const MIN_ITEM_SCALE: f32 = 0.1;
pub const MAX_ITEM_SCALE: f32 = 8.0;
/// Most dropped-item pose overrides one mod retains.
pub const MAX_ITEM_TRANSFORMS: usize = 64;
/// Bounds of one `presentation.item-transform` angle in degrees.
pub const MAX_ITEM_TRANSFORM_ANGLE: f32 = 36_000.0;
/// Bounds of `presentation.item-transform.offset-y` in blocks.
pub const MAX_ITEM_TRANSFORM_OFFSET_Y: f32 = 8.0;
/// Bounds of `presentation.set-gui-scale`; the client also lowers the scale to fit the window.
pub const MIN_GUI_SCALE: f32 = 0.5;
pub const MAX_GUI_SCALE: f32 = 8.0;
/// Most mod lines one item's tooltip shows, across every mod.
pub const MAX_ITEM_TOOLTIP_LINES: usize = 8;
/// Most UTF-8 bytes in one tooltip line.
pub const MAX_TOOLTIP_LINE_BYTES: usize = 96;
/// Most clickable chat spans one mod retains.
pub const MAX_CHAT_ACTIONS: usize = 32;
/// Most UTF-8 bytes of chat text one action matches.
pub const MAX_CHAT_ACTION_TEXT_BYTES: usize = 96;
/// Most UTF-8 bytes in one chat action's reported id.
pub const MAX_CHAT_ACTION_ID_BYTES: usize = 48;

/// Maximum names per hidden visual replacement, including duplicates.
pub const MAX_HIDDEN_VISUALS: usize = 16;
/// Maximum UTF-8 bytes in one visual name.
pub const MAX_VISUAL_NAME_BYTES: usize = 32;

/// Validated local presentation requests carried by a committed frame.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HiddenVisuals {
    pub nausea: bool,
    pub blindness: bool,
    pub darkness: bool,
    pub night_vision: bool,
    pub movement_speed_fov: bool,
}

impl HiddenVisuals {
    /// Combines independent requests without assigning ownership to a single mod.
    #[must_use]
    pub fn union(self, other: Self) -> Self {
        Self {
            nausea: self.nausea || other.nausea,
            blindness: self.blindness || other.blindness,
            darkness: self.darkness || other.darkness,
            night_vision: self.night_vision || other.night_vision,
            movement_speed_fov: self.movement_speed_fov || other.movement_speed_fov,
        }
    }
}

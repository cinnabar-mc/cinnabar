//! Bounded cosmetic HUD data rendered by the host's JSON-UI engine.

use serde::{Deserialize, Serialize};
use std::collections::HashSet;

mod anchor;
mod bindings;
mod elements;
mod geometry;
pub use bindings::{HudBindings, MAX_HUD_BINDINGS};
pub use elements::{
    ElementState, ElementStates, HiddenElements, HudViewport, PanelLayout, PanelPress,
    VanillaElement,
};
pub use geometry::{HudGeometry, HudGeometryRequests, MAX_HUD_GEOMETRY_REQUESTS};
/// Bound for one read-only server text field crossing an extension callback.
pub const MAX_OBSERVED_TEXT_BYTES: usize = 256;
/// Bound for the newest received chat history imported by one callback.
pub const MAX_OBSERVED_CHAT_MESSAGES: usize = 32;
/// Maximum received messages returned by one incremental history import.
pub const MAX_CHAT_READ_MESSAGES: usize = 4;
pub const MAX_HUD_CARDS: usize = 64;
pub const MAX_TEXT_BYTES: usize = 96;
/// Uniform HUD scales shared by admission and the native layout editor.
pub const MIN_CARD_SCALE: f32 = 0.25;
pub const MAX_CARD_SCALE: f32 = 5.;
pub const MAX_CARD_WIDTH: f32 = 512.;
/// Largest unscaled corner radius, in GUI pixels, of card and text-plate backgrounds.
pub const MAX_CARD_BACKGROUND_RADIUS: f32 = 16.;
/// Card background radius when omitted, matching the original card template.
pub const DEFAULT_CARD_BACKGROUND_RADIUS: f32 = 3.;
pub const DEFAULT_CARD_WIDTH: f32 = 148.;

/// Accepts a local card name; qualified and foreign-owner names cannot be selected.
pub fn valid_card_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 48
        && id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"_-".contains(&byte))
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Anchor {
    #[default]
    TopLeft,
    /// Keeps the card horizontally centered as its size or viewport changes.
    TopCenter,
    TopRight,
    Left,
    Center,
    Right,
    BottomLeft,
    BottomCenter,
    BottomRight,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Hud {
    pub cards: Vec<Card>,
    /// Enables host-owned corner handles for uniform card resizing.
    #[serde(default)]
    pub resizable: bool,
    /// Host-only inclusive scale bounds narrower than the card range, for host previews whose
    /// painter supports fewer sizes. JSON cannot set this bound.
    #[serde(skip)]
    pub scale_range: Option<[f32; 2]>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Card {
    pub id: String,
    #[serde(default)]
    pub editor_label: String,
    /// Host-measured preview bounds in GUI pixels. JSON cannot set this geometry.
    #[serde(skip)]
    pub editor_size: Option<[f32; 2]>,
    #[serde(default)]
    pub anchor: Anchor,
    /// GUI pixels inward from edge anchors, or right/down from centered axes.
    #[serde(default)]
    pub offset: [f32; 2],
    #[serde(default = "unit")]
    pub scale: f32,
    /// Fractions of available travel (viewport minus the scaled card size).
    #[serde(default)]
    pub position: Option<[f32; 2]>,
    #[serde(default = "background_opacity")]
    pub background_opacity: f32,
    /// Unscaled GUI-pixel background corner radius, 0 through 16; paint clamps it to half the
    /// shorter side.
    #[serde(default = "background_radius")]
    pub background_radius: f32,
    /// Unscaled GUI-pixel width, 1 through 512.
    #[serde(default = "card_width")]
    pub width: f32,
    /// Optional factory placement used only by the host-owned layout editor.
    #[serde(default)]
    pub reset_anchor: Option<Anchor>,
    #[serde(default)]
    pub reset_offset: Option<[f32; 2]>,
    /// Optional factory scale restored by the layout editor.
    #[serde(default)]
    pub reset_scale: Option<f32>,
}

impl Default for Card {
    fn default() -> Self {
        Self {
            id: String::new(),
            editor_label: String::new(),
            editor_size: None,
            anchor: Anchor::default(),
            offset: [0.; 2],
            scale: unit(),
            position: None,
            background_opacity: background_opacity(),
            background_radius: background_radius(),
            width: card_width(),
            reset_anchor: None,
            reset_offset: None,
            reset_scale: None,
        }
    }
}

impl Card {
    /// Names editor rows and feedback consistently, falling back to the stable card ID.
    pub fn editor_name(&self) -> &str {
        if self.editor_label.is_empty() {
            &self.id
        } else {
            &self.editor_label
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Placement {
    pub id: String,
    pub anchor: Anchor,
    pub offset: [f32; 2],
    pub scale: f32,
    pub position: Option<[f32; 2]>,
}

impl Placement {
    /// Captures authored placement without card artwork, text or runtime layout caches.
    pub fn capture(card: &Card) -> Self {
        Self {
            id: card.id.clone(),
            anchor: card.anchor,
            offset: card.offset,
            scale: card.scale,
            position: card.position,
        }
    }

    /// Restores placement onto a card already matched by ID, leaving its content intact.
    pub fn apply_to(&self, card: &mut Card) {
        card.anchor = self.anchor;
        card.offset = self.offset;
        card.scale = self.scale;
        card.position = self.position;
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct EditorResult {
    pub saved: bool,
    pub reset: bool,
    pub placements: Vec<Placement>,
}

fn unit() -> f32 {
    1.
}
/// Admits a finite unscaled background corner radius within its published bound.
pub(crate) fn background_radius_valid(radius: f32) -> bool {
    radius.is_finite() && (0. ..=MAX_CARD_BACKGROUND_RADIUS).contains(&radius)
}
/// Preserves the existing card surface alpha when the new field is omitted.
fn background_opacity() -> f32 {
    0.82
}
/// Keeps the original card rounding when the radius is omitted.
fn background_radius() -> f32 {
    DEFAULT_CARD_BACKGROUND_RADIUS
}
/// Keeps omitted dimensions identical to the original host-owned card template.
fn card_width() -> f32 {
    DEFAULT_CARD_WIDTH
}
/// Whether `value` is the bounded plain single-line text HUD cards and editor captions accept.
pub fn plain_text_valid(value: &str) -> bool {
    text(value).is_ok()
}

fn text(value: &str) -> Result<(), String> {
    if value.len() > MAX_TEXT_BYTES || value.chars().any(|c| c.is_control() || c == '§') {
        return Err("HUD text must be bounded plain single-line text".into());
    }
    Ok(())
}
impl Hud {
    /// Inclusive bounds every card scale and editor scaling gesture stays within.
    pub fn scale_bounds(&self) -> [f32; 2] {
        self.scale_range.unwrap_or([MIN_CARD_SCALE, MAX_CARD_SCALE])
    }

    /// Rejects unbounded or malformed guest data before publication.
    pub fn validate(&self) -> Result<(), String> {
        if self.scale_range.is_some_and(|[lo, hi]| {
            !(lo.is_finite()
                && hi.is_finite()
                && MIN_CARD_SCALE <= lo
                && lo < hi
                && hi <= MAX_CARD_SCALE)
        }) {
            return Err("HUD scale bounds exceed the card scale range".into());
        }
        let [min_scale, max_scale] = self.scale_bounds();
        if self.cards.len() > MAX_HUD_CARDS {
            return Err("HUD has too many cards".into());
        }
        let mut ids = HashSet::new();
        for card in &self.cards {
            if !valid_card_id(&card.id) || !ids.insert(&card.id) {
                return Err("HUD cards require bounded unique identifiers".into());
            }
            text(&card.editor_label)?;
            if card
                .editor_size
                .is_some_and(|size| size.into_iter().any(|side| !side.is_finite() || side <= 0.))
                || card.reset_scale.is_some_and(|scale| {
                    !scale.is_finite() || !(min_scale..=max_scale).contains(&scale)
                })
                || !card.scale.is_finite()
                || !(min_scale..=max_scale).contains(&card.scale)
                || card.offset.into_iter().any(|v| !v.is_finite())
                || !card.background_opacity.is_finite()
                || !(0. ..=1.).contains(&card.background_opacity)
                || !background_radius_valid(card.background_radius)
                || !card.width.is_finite()
                || !(1. ..=MAX_CARD_WIDTH).contains(&card.width)
                || card.position.is_some_and(|p| {
                    p.into_iter()
                        .any(|v| !v.is_finite() || !(0. ..=1.).contains(&v))
                })
                || card
                    .reset_offset
                    .is_some_and(|p| p.into_iter().any(|v| !v.is_finite()))
            {
                return Err("HUD card geometry exceeds its bounds".into());
            }
        }
        Ok(())
    }
}
#[cfg(test)]
#[path = "mod_hud/tests.rs"]
mod test_suite;

//! A draw painted mid-fade, kept with the 8-bit alpha it was painted at: slow stretches of a fade
//! paint the same pixels for many frames.

use super::paint::NodeAnim;

/// One draw's running fade.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Fade {
    /// Layout keys and static alphas of the controls fading the draw.
    controls: Vec<(String, f32)>,
    /// Product of the draw's other alphas.
    alpha_static: f32,
    /// The alpha of the draw's own colour.
    color: u8,
    painted: Option<u8>,
}

impl Fade {
    /// `anim`'s draw of a colour with alpha `color`, painted at `opacity`.
    pub(super) fn new(anim: &NodeAnim, color: u8, opacity: f32) -> Self {
        Self {
            controls: anim
                .alpha
                .iter()
                .map(|control| (control.key.clone(), control.rest_alpha))
                .collect(),
            alpha_static: anim.alpha_static,
            color,
            painted: painted(color, opacity),
        }
    }

    /// Whether the draw would paint the same alpha now. `written` gives the alpha the component at
    /// a key last wrote, or none once the component is gone.
    pub(super) fn holds(&self, written: impl Fn(&str) -> Option<Option<f32>>) -> bool {
        self.controls
            .iter()
            .try_fold(self.alpha_static, |opacity, (key, rest)| {
                Some(opacity * written(key)?.unwrap_or(*rest))
            })
            .is_some_and(|opacity| painted(self.color, opacity) == self.painted)
    }
}

/// The alpha the painter gives a colour at `opacity`, or none when it skips the draw. It must
/// round as the painter does; frame-reuse checks in debug builds compare whole frames.
fn painted(color: u8, opacity: f32) -> Option<u8> {
    (opacity > 0.0).then(|| (f32::from(color) * opacity.clamp(0.0, 1.0)).round() as u8)
}

//! A draw painted mid-fade, kept with the 8-bit alpha it was painted at. Held fades step on the HUD
//! motion grid, so between steps, and on slow stretches, frames repeat their pixels.

use super::paint::NodeAnim;

/// Seconds before a step at which the clock counts as on it, against rounding.
const STEP_SLACK: f64 = 1e-5;

/// The `elapsed` seconds a held fade is drawn at when the clock reads `now`: those at the clock's
/// last step, or none before the fade began. Every fade shares the steps, so overlapping ones move
/// on the same frames.
pub(super) fn stepped(elapsed: f64, now: f64, hud_step_millis: u64) -> f64 {
    let period = hud_step_millis as f64 / 1_000.0;
    let step = ((now + STEP_SLACK) / period).floor() * period;
    (elapsed - (now - step).max(0.0)).max(0.0)
}

/// One draw's running fade.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Fade {
    /// Layout keys and static alphas of the controls fading the draw.
    controls: Vec<(String, f32)>,
    /// Product of the draw's other alphas.
    alpha_static: f32,
    /// The alpha of the draw's own colour.
    color: Option<u8>,
    opacity: f32,
}

impl Fade {
    /// `anim`'s draw of a colour with alpha `color`, painted at `opacity`.
    pub(super) fn new(anim: &NodeAnim, color: Option<u8>, opacity: f32) -> Self {
        Self {
            controls: anim
                .alpha
                .iter()
                .map(|control| (control.key.clone(), control.rest_alpha))
                .collect(),
            alpha_static: anim.alpha_static,
            color,
            opacity,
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
            .is_some_and(|opacity| match self.color {
                Some(color) => painted(color, opacity) == painted(color, self.opacity),
                None => opacity == self.opacity,
            })
    }
}

/// The alpha the painter gives a colour at `opacity`, or none when it skips the draw. It must
/// round as the painter does; frame-reuse checks in debug builds compare whole frames.
pub(super) fn painted(color: u8, opacity: f32) -> Option<u8> {
    (opacity > 0.0).then(|| (f32::from(color) * opacity.clamp(0.0, 1.0)).round() as u8)
}

#[cfg(test)]
mod tests {
    use super::stepped;

    /// Fades that began at different times move on the same frames, by whole steps of any display,
    /// and none is drawn from before it began.
    #[test]
    fn fades_move_together_on_the_clocks_steps() {
        for step in [16, 11, 8, 6, 4, 1] {
            for began in [1.0, 1.0035, 1.01] {
                let mut last = stepped(1.009 - began, 1.009, step);
                for millis in 1_010..2_000_u32 {
                    let now = f64::from(millis) / 1_000.0;
                    let drawn = stepped(now - began, now, step);
                    let moved = drawn - last;
                    if u64::from(millis).is_multiple_of(step) {
                        let late = now - began - drawn;
                        assert!(late.abs() < 1e-9, "step {step}: late at {millis} ms");
                    } else {
                        assert!(moved.abs() < 1e-9, "step {step}: moved at {millis} ms");
                    }
                    last = drawn;
                }
            }
        }
        assert_eq!(stepped(0.0, 1.015, 16), 0.0);
        assert_eq!(stepped(0.003, 1.015, 16), 0.0);
    }
}

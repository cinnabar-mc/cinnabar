//! A draw painted mid-fade, kept with the 8-bit alpha it was painted at. Held fades step on the HUD
//! motion grid, so between steps, and on slow stretches, frames repeat their pixels.

use super::paint::NodeAnim;

/// The `elapsed` seconds a held fade is drawn at when the clock reads `now`: those at the clock's
/// last step, or none before the fade began. Every fade shares the steps, so overlapping ones move
/// on the same frames.
pub(super) fn stepped(elapsed: f64, now: f64, sample_millis: u64) -> f64 {
    let step = sample_millis as f64 / 1_000.0;
    (elapsed - (now - step).max(0.0)).max(0.0)
}

/// One draw's running fade.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Fade {
    /// Output leaf when a single node carries the sampled opacity.
    pub(super) target: Option<usize>,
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
            target: None,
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

    /// Retargets a visible, singly tinted draw without changing its visibility or shape.
    pub(super) fn patch(
        &mut self,
        written: impl Fn(&str) -> Option<Option<f32>>,
        apply: impl FnOnce(usize, u8, u8) -> bool,
    ) -> Option<()> {
        let opacity = self
            .controls
            .iter()
            .try_fold(self.alpha_static, |opacity, (key, rest)| {
                Some(opacity * written(key)?.unwrap_or(*rest))
            })?;
        let color = self.color?;
        let before = painted(color, self.opacity)?;
        let after = painted(color, opacity)?;
        if before != after {
            if before == 0 || after == 0 || !apply(self.target?, before, after) {
                return None;
            }
            self.opacity = opacity;
        }
        Some(())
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
    use crate::HudCadence;

    /// Fades that began at different times move on the same frames, by whole steps of any display,
    /// and none is drawn from before it began.
    #[test]
    fn fades_move_together_on_the_clocks_steps() {
        for step in [16, 11, 8, 6, 4, 1] {
            let grid = HudCadence::fixed(step);
            for began in [1.0, 1.0035, 1.01] {
                let mut last = stepped(1.009 - began, 1.009, grid.sample(1_009));
                for millis in 1_010..2_000_u32 {
                    let now = f64::from(millis) / 1_000.0;
                    let drawn = stepped(now - began, now, grid.sample(u64::from(millis)));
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
        assert_eq!(stepped(0.0, 1.015, 1_008), 0.0);
        assert_eq!(stepped(0.003, 1.015, 1_008), 0.0);
    }
}

#[test]
fn a_patch_uses_the_painted_alpha_and_rejects_visibility_changes() {
    let mut fade = Fade {
        target: Some(4),
        controls: vec![("title".into(), 1.)],
        alpha_static: 0.5,
        color: Some(201),
        opacity: 0.5,
    };
    assert_eq!(
        fade.patch(
            |_| Some(Some(0.5)),
            |node, old, new| (node, old, new) == (4, 101, 50)
        ),
        Some(())
    );
    assert!(fade.holds(|_| Some(Some(0.5))));
    assert_eq!(fade.patch(|_| Some(Some(0.)), |_, _, _| panic!()), None);
}

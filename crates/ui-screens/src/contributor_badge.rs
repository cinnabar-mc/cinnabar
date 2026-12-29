//! The contributors' badge: the Cinnabar gem in a gold setting, crossed by a brief sparkle.
//!
//! Name tags and the tab list pick their frame here, so every contributor sparkles together.

/// The badge's built-in texture path.
pub const CONTRIBUTOR_BADGE: &str = "textures/ui/cinnabar_contributor_badge";
/// [`FRAMES`] gem-sized frames, left to right: the gem at rest, then its sparkle.
pub const CONTRIBUTOR_BADGE_PNG: &[u8] =
    include_bytes!("../../../assets/java-hud/textures/ui/cinnabar_contributor_badge.png");
/// Frames in the sheet.
pub const FRAMES: u32 = 10;
/// How long each sparkle frame shows.
pub const STEP_MILLIS: u64 = 50;
/// Steps from one sparkle to the next: four seconds.
const CYCLE_STEPS: u64 = 80;

/// The frame to draw after `step` whole [`STEP_MILLIS`].
pub fn frame(step: u64) -> u32 {
    in_sheet((step % CYCLE_STEPS) as u32)
}

/// `frame`, or the gem at rest for a frame the sheet does not have.
pub fn in_sheet(frame: u32) -> u32 {
    if frame < FRAMES { frame } else { 0 }
}

/// The next step whose [`frame`] differs from the one at `step`.
pub fn next_change(step: u64) -> u64 {
    let at = step % CYCLE_STEPS;
    let wait = if at < u64::from(FRAMES) {
        1
    } else {
        CYCLE_STEPS - at + 1
    };
    step.saturating_add(wait)
}

/// The left and right edges of `frame`, as fractions of the sheet's width.
pub fn span(frame: u32) -> [f32; 2] {
    let frame = in_sheet(frame);
    [frame, frame + 1].map(|edge| edge as f32 / FRAMES as f32)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A redraw scheduled by `next_change` neither misses a frame nor repeats one.
    #[test]
    fn each_change_is_the_first_step_with_another_frame() {
        for step in 0..2 * CYCLE_STEPS {
            let change = next_change(step);
            assert!((step..change).all(|step| frame(step) == frame(change - 1)));
            assert_ne!(frame(change), frame(step), "step {step}");
        }
        let shown = (0..CYCLE_STEPS).filter(|&step| frame(step) != 0).count();
        assert_eq!(shown, FRAMES as usize - 1, "one sparkle a cycle");
    }

    /// A frame past the sheet rests instead of reaching the sheet's neighbours in an atlas.
    #[test]
    fn spans_stay_inside_the_sheet() {
        assert_eq!(span(FRAMES - 1), [0.9, 1.0]);
        for frame in [FRAMES, u32::MAX] {
            assert_eq!(span(frame), span(0));
        }
    }

    /// The sparkle recolours the gem and never changes the badge's outline.
    #[test]
    fn frames_share_the_plain_badges_outline() {
        let decode = |png| image::load_from_memory(png).unwrap().into_rgba8();
        let gem = decode(crate::player_list::CINNABAR_BADGE_PNG);
        let sheet = decode(CONTRIBUTOR_BADGE_PNG);
        assert_eq!(
            sheet.dimensions(),
            (gem.width() * FRAMES, gem.height()),
            "the sheet is a row of gem-sized frames"
        );
        for (x, y, pixel) in sheet.enumerate_pixels() {
            assert_eq!(pixel[3], gem.get_pixel(x % gem.width(), y)[3]);
        }
    }
}

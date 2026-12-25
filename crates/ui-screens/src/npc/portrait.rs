//! Places the NPC's own model in the dialogue's window beside its text.

use protocol::NpcPortraitOffsets;

/// GUI units of a control's width and height that one step of model size takes.
const STEP: [f32; 2] = [20.0, 39.0];
/// GUI units a block spans per step.
const BLOCK_UNITS: f32 = 10.0;
/// A model whose collision box has a longer side than this many blocks shrinks to it.
const FULL_SIZE_BLOCKS: f32 = 2.0;
/// How far down the control an unmoved model stands.
const FEET_FRACTION: f32 = 0.8;
/// The dialogue turns the model this far toward its text.
const TEXT_TURN_DEGREES: f32 = 30.0;
/// Room a placement leaves in `f32` for the bone and pixel scales drawing multiplies it by.
const PROJECTION_HEADROOM: f32 = 1.0e6;

/// A portrait's model in its control.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Placement {
    /// The model's feet in GUI units from the control's top left.
    pub feet: [f32; 2],
    /// GUI units a block spans toward the viewer's right, up and toward the viewer.
    pub block: [f32; 3],
    /// Degrees about the model's own axes; positive yaw turns its face to the viewer's right.
    pub rotate: [f32; 3],
}

/// Places a model with a collision box of `bounds` blocks in a control of `size` GUI units;
/// `None` when the control has no extent or drawing `offsets` would overflow.
pub fn place(
    size: [f32; 2],
    gui_scale: f32,
    bounds: [f32; 3],
    offsets: &NpcPortraitOffsets,
) -> Option<Placement> {
    let steps = (size[0] / STEP[0]).min(size[1] / STEP[1]);
    let drawable = steps > 0.0 && steps.is_finite() && gui_scale > 0.0;
    let placement = drawable.then(|| {
        let longest = bounds.into_iter().fold(0.0, f32::max);
        let block = steps * BLOCK_UNITS * (FULL_SIZE_BLOCKS / longest).min(1.0);
        let [pitch, yaw, roll] = offsets.rotate;
        Placement {
            feet: [
                size[0] * 0.5 + offsets.translate[0],
                size[1] * FEET_FRACTION - steps / gui_scale + offsets.translate[1],
            ],
            block: offsets.scale.map(|scale| scale * block),
            rotate: [pitch, yaw + TEXT_TURN_DEGREES, roll],
        }
    })?;
    let mut scaled = placement.feet.iter().chain(&placement.block);
    let projects = scaled.all(|value| (value * PROJECTION_HEADROOM).is_finite());
    projects.then_some(placement)
}

#[cfg(test)]
mod tests {
    use super::*;

    const NPC_BOUNDS: [f32; 3] = [0.6, 2.1, 0.6];
    const NPC_OFFSETS: NpcPortraitOffsets = NpcPortraitOffsets {
        translate: [-7.0, 50.0, 0.0],
        rotate: [0.0; 3],
        scale: [1.75; 3],
    };

    fn close(actual: f32, expected: f32) {
        assert!((actual - expected).abs() < 0.01, "{actual} vs {expected}");
    }

    /// The dialogue's window clips a control half again its height, so the vanilla NPC shows
    /// from the head down to the chest.
    #[test]
    fn the_npc_shows_its_head_and_chest_in_the_window() {
        let (window, control) = (96.0, 144.0);
        let placement = place([80.0, control], 3.0, NPC_BOUNDS, &NPC_OFFSETS).unwrap();
        close(placement.feet[0], 33.0);
        close(placement.feet[1], 163.97);
        close(placement.block[1], 61.54);
        close(placement.rotate[1], 30.0);
        let top = (control - window) * 0.5;
        let head = placement.feet[1] - 2.0 * placement.block[1];
        assert!(head > top && head < top + window * 0.5);
        assert!(placement.feet[1] > top + window);
    }

    /// Only a model over two blocks shrinks; its longest side then fills the same space.
    #[test]
    fn tall_models_shrink_to_the_full_size() {
        let block = |height| {
            let offsets = NpcPortraitOffsets::default();
            place([80.0, 156.0], 2.0, [0.6, height, 0.6], &offsets)
                .unwrap()
                .block[1]
        };
        close(block(1.0), 40.0);
        close(block(2.0), 40.0);
        close(block(4.0), 20.0);
    }

    #[test]
    fn a_control_without_an_extent_places_nothing() {
        assert_eq!(place([0.0, 144.0], 3.0, NPC_BOUNDS, &NPC_OFFSETS), None);
        assert_eq!(place([80.0, f32::NAN], 3.0, NPC_BOUNDS, &NPC_OFFSETS), None);
    }

    /// The renderer rejects the whole frame for one non-finite bone, so none may reach it.
    #[test]
    fn huge_finite_offsets_place_nothing() {
        let place = |offsets: NpcPortraitOffsets| place([80.0, 144.0], 1.0, NPC_BOUNDS, &offsets);
        for huge in [3.0e38, -3.0e38] {
            for axis in 0..2 {
                let mut offsets = NPC_OFFSETS;
                offsets.translate[axis] = huge;
                assert_eq!(place(offsets), None, "translate {axis} {huge}");
            }
        }
        // The first overflows here; the second only once a bone or pixel scale multiplies it.
        for huge in [1.0e37, 7.0e36, -1.0e37] {
            for axis in 0..3 {
                let mut offsets = NPC_OFFSETS;
                offsets.scale[axis] = huge;
                assert_eq!(place(offsets), None, "scale {axis} {huge}");
            }
        }
    }
}

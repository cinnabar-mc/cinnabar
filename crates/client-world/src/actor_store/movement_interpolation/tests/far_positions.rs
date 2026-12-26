use super::*;

/// A remote player one tick into a walk from `start`, where they had settled, towards `target`.
fn walking(start: [f32; 3], target: [f32; 3]) -> ActorStore {
    let mut store = player(0.0);
    corners::move_to(&mut store, 2, start, true);
    store.advance_interpolation_ticks(1);
    corners::move_to(&mut store, 3, target, false);
    store.advance_interpolation_ticks(1);
    let actor = store.get(1).unwrap();
    let drawn = |alpha| actor.interpolated_position(alpha).unwrap().into_inner();
    assert_eq!(drawn(0.0), start);
    assert_ne!(drawn(1.0), start);
    store
}

/// Draws one walking player between ticks at evenly spaced fractions, 150,000 blocks out.
/// The remainder keeps every step equal; without it the 32-bit positions jump or stand still.
#[test]
fn a_remote_player_far_from_the_origin_moves_in_even_steps() {
    const FRACTIONS: u32 = 16;
    let store = walking([150_000.5, 0.0, -150_000.5], [150_000.8, 0.0, -150_000.2]);
    let actor = store.get(1).unwrap();
    let positions = |exact: bool| {
        (0..=FRACTIONS)
            .map(|step| {
                let alpha = step as f32 / FRACTIONS as f32;
                let rounded = actor.interpolated_position(alpha).unwrap().into_inner();
                let remainder = actor.interpolated_position_remainder(alpha);
                std::array::from_fn(|axis| {
                    let remainder = if exact { remainder[axis] } else { 0.0 };
                    f64::from(rounded[axis]) + f64::from(remainder)
                })
            })
            .collect::<Vec<[f64; 3]>>()
    };
    let unevenness = |positions: Vec<[f64; 3]>| {
        positions
            .windows(3)
            .flat_map(|step| (0..3).map(|axis| step[0][axis] - 2.0 * step[1][axis] + step[2][axis]))
            .fold(0.0_f64, |largest, difference| largest.max(difference.abs()))
    };
    assert!(unevenness(positions(true)) < 1.0e-6);
    assert!(unevenness(positions(false)) > 0.01);
}

/// A player standing on a tick's position, and heights, need no remainder.
#[test]
fn a_position_that_was_not_rounded_has_no_remainder() {
    let store = walking([150_000.5, 70.125, 3.25], [150_000.8, 71.5, 3.75]);
    let actor = store.get(1).unwrap();
    for alpha in [0.0, 1.0] {
        assert_eq!(actor.interpolated_position_remainder(alpha), [0.0; 3]);
    }
    assert_eq!(actor.interpolated_position_remainder(0.3)[1], 0.0);
}

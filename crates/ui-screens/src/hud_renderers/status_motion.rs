//! Vertical motion for status icons. Hunger uses renderer updates; heart timing
//! still needs independent measurement.

/// Hearts vibrate while health plus absorption is at most this many half-hearts.
const LOW_HEALTH_HALVES: u32 = 4;
/// Gap ticks appended to the regeneration wave after it passes the last heart.
const REGEN_WAVE_GAP: u64 = 5;
/// GUI px a regenerating heart rises at the crest of the wave.
const REGEN_LIFT: f32 = 2.0;

fn mix(tick: u64, index: u32) -> u64 {
    let mut value = tick
        .wrapping_mul(0x9E37_79B9_7F4A_7C15)
        .wrapping_add(u64::from(index).wrapping_mul(0xD1B5_4A32_D192_ED03));
    value = (value ^ (value >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    value = (value ^ (value >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    value ^ (value >> 31)
}

/// Whether hearts move with the tick: low-health vibration or the regeneration wave.
pub(super) fn hearts_move(halves_with_absorption: u32, regenerating: bool) -> bool {
    halves_with_absorption <= LOW_HEALTH_HALVES || regenerating
}

/// Upward lift in GUI px for the heart at `index` (0 = no motion, positive = up).
pub(super) fn heart_lift(
    index: u32,
    health_hearts: u32,
    halves_with_absorption: u32,
    regenerating: bool,
    tick: u64,
) -> f32 {
    let mut lift = 0.0;
    if !hearts_move(halves_with_absorption, regenerating) {
        return lift;
    }
    if halves_with_absorption <= LOW_HEALTH_HALVES {
        lift += (mix(tick, index) & 1) as f32;
    }
    if regenerating && u64::from(index) == tick % (u64::from(health_hearts) + REGEN_WAVE_GAP) {
        lift += REGEN_LIFT;
    }
    lift
}

/// True on the renderer updates where the hunger row shakes: saturation empty, pulsing
/// more often as the food level drops.
pub(super) fn hunger_shakes(saturation_empty: bool, food_points: u32, updates: u64) -> bool {
    saturation_empty && updates.is_multiple_of(u64::from(food_points) * 3 + 1)
}

/// Vertical offset in GUI px (-1 or 0) for one hunger icon during a shake.
pub(super) fn hunger_shake_offset(index: u32, updates: u64) -> f32 {
    (mix(updates, index) & 1) as f32 - 1.0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn healthy_idle_hearts_do_not_move() {
        for index in 0..10 {
            assert_eq!(heart_lift(index, 10, 20, false, 123), 0.0);
        }
    }

    /// A new tick repaints the hearts only while they move.
    #[test]
    fn heart_ticks_change_the_paint_only_while_hearts_move() {
        let hearts = |current: u32, regenerating: bool, tick: u64| super::super::HeartPaint {
            current,
            health_hearts: 10,
            total: 10,
            tick,
            regenerating,
            ..Default::default()
        };
        assert!(hearts(20, false, 1).paints_as(&hearts(20, false, 2)));
        assert!(!hearts(4, false, 1).paints_as(&hearts(4, false, 2)));
        assert!(!hearts(20, true, 1).paints_as(&hearts(20, true, 2)));
        assert!(!hearts(20, false, 1).paints_as(&hearts(19, false, 1)));
    }

    #[test]
    fn low_health_jitters_within_one_pixel() {
        let lifts: Vec<f32> = (0..64)
            .map(|tick| heart_lift(3, 10, 4, false, tick))
            .collect();
        assert!(lifts.iter().all(|lift| (0.0..=1.0).contains(lift)));
        assert!(lifts.contains(&0.0) && lifts.contains(&1.0));
    }

    #[test]
    fn regeneration_wave_lifts_one_heart_per_tick_then_pauses() {
        for tick in 0..15u64 {
            let raised: Vec<u32> = (0..10)
                .filter(|index| heart_lift(*index, 10, 20, true, tick) > 0.0)
                .collect();
            if tick < 10 {
                assert_eq!(raised, vec![tick as u32]);
            } else {
                assert!(raised.is_empty());
            }
        }
    }

    #[test]
    fn hunger_shake_needs_empty_saturation() {
        assert!(!hunger_shakes(false, 20, 0));
        assert!(hunger_shakes(true, 20, 0));
        assert!(!hunger_shakes(true, 20, 1));
        assert!(hunger_shakes(true, 0, 7));
    }

    /// A frame may repeat a hunger row only at updates that draw the same cells.
    #[test]
    fn hunger_rows_reported_alike_draw_the_same_cells() {
        let row = |saturation_empty| super::super::HungerPaint {
            current: 7,
            saturation_empty,
            sprites: Some(
                ["background", "full", "half"]
                    .map(|texture| super::super::Cell::icon([0.0; 2], texture)),
            ),
        };
        let period = 7 * 3 + 1;
        for updates in 1..period * 3 {
            for row in [row(false), row(true)] {
                if row.draws_alike(updates, updates + 1) {
                    assert!(row.cells(updates).eq(row.cells(updates + 1)), "{updates}");
                }
            }
            assert!(row(false).draws_alike(updates, updates + 1));
            let moves = [0, period - 1].contains(&(updates % period));
            assert_eq!(row(true).draws_alike(updates, updates + 1), !moves);
        }
    }

    #[test]
    fn hunger_shake_offset_is_neutral_or_upward() {
        let offsets: Vec<_> = (0..64)
            .map(|update| hunger_shake_offset(2, update))
            .collect();
        assert!(offsets.iter().all(|offset| [-1.0, 0.0].contains(offset)));
        assert!(offsets.contains(&-1.0) && offsets.contains(&0.0));
    }
}

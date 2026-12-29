//! Short rotation arcs in interpolated visual poses. Authoritative ticks always
//! use the standard trigonometric functions, including for the same skeleton.

/// Taylor series on [-pi/4, pi/4]. No range reduction on large or invalid pack
/// angles: delegate them to the same implementation used by the exact path.
#[inline]
pub(super) fn sin_cos(x: f32) -> (f32, f32) {
    if x.abs() <= std::f32::consts::FRAC_PI_4 {
        let t = x * x;
        let s = -1.0 / 6.0 + t * (1.0 / 120.0 + t * (-1.0 / 5040.0 + t * (1.0 / 362880.0)));
        let c = -0.5 + t * (1.0 / 24.0 + t * (-1.0 / 720.0 + t * (1.0 / 40320.0)));
        (x * (1.0 + t * s), 1.0 + t * c)
    } else {
        x.sin_cos()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn small_rotations_stay_accurate_and_large_inputs_are_exact() {
        for i in -90_000..=90_000 {
            let x = (i as f32 * 0.001).to_radians() * 0.5;
            let (s, c) = sin_cos(x);
            assert!((s - x.sin()).abs() <= 2.0e-7);
            assert!((c - x.cos()).abs() <= 2.0e-7);
            assert!((s * s + c * c - 1.0).abs() <= 4.0e-7);
        }
        for x in [-0.0, 0.0, -0.8, 1.0, 10.0, 1.0e20, f32::MAX] {
            let (s, c) = sin_cos(x);
            assert_eq!(s.to_bits(), x.sin().to_bits());
            assert_eq!(c.to_bits(), x.cos().to_bits());
        }
        for x in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
            let (s, c) = sin_cos(x);
            assert!(s.is_nan() && c.is_nan());
        }
    }
}

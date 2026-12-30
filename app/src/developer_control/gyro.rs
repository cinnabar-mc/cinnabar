//! Loopback samples follow the native queue and the same gameplay gates.
use crate::{platform_devices::ingress, semantic_controls::gyro::GyroRuntime};
use bevy::prelude::World;
use semantic_input::{DisplayOrientation, GyroSample};

/// Validates a sample before marking the current preview as synthetic.
pub(super) fn inject(
    world: &mut World,
    gyro_rad_s: [f32; 3],
    gravity: Option<[f32; 3]>,
    dt_s: f32,
    rotation: i32,
) -> Result<serde_json::Value, String> {
    let orientation =
        DisplayOrientation::from_rotation(rotation).ok_or("rotation must be 0 through 3")?;
    let sample = GyroSample {
        gyro_rad_s,
        gravity,
        dt_s,
        orientation,
    };
    if !sample.valid() {
        return Err("Expected finite motion and a positive sensor interval".into());
    }
    world
        .get_resource_mut::<GyroRuntime>()
        .ok_or("Gyro runtime unavailable")?
        .synthetic = true;
    ingress::push_platform_gyro_sample(sample);
    Ok(serde_json::json!({"queued":true}))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn loopback_uses_the_platform_queue() {
        let _guard = ingress::lock_test_globals();
        let mut world = World::new();
        world.init_resource::<GyroRuntime>();
        let mut samples = vec![];
        ingress::drain_platform_gyro_samples(&mut samples);
        assert!(inject(&mut world, [0.; 3], None, 0., 0).is_err());
        inject(&mut world, [0., 1., 0.], None, 0.01, 3).unwrap();
        ingress::drain_platform_gyro_samples(&mut samples);
        assert_eq!(samples.len(), 1);
        assert_eq!(samples[0].orientation, DisplayOrientation::LandscapeRight);
        assert!(world.resource::<GyroRuntime>().synthetic);
    }
}

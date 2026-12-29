use super::*;
use crate::world::EmptyWorld;

fn system(rate: &str) -> ParticleSystem {
    let effect = format!(
        r#"{{"particle_effect":{{"description":{{"identifier":"minecraft:thin","basic_render_parameters":{{"material":"particles_alpha","texture":"x"}}}},
        "components":{{
          "minecraft:emitter_lifetime_once":{{"active_time":1}},
          {rate},
          "minecraft:emitter_shape_point":{{}},
          "minecraft:particle_lifetime_expression":{{"max_lifetime":10}},
          "minecraft:particle_appearance_billboard":{{"size":[0.1,0.1],"facing_camera_mode":"lookat_xyz","uv":{{"uv":[0,0],"uv_size":[1,1]}}}}}}}}}}"#
    );
    let mut system = ParticleSystem::default();
    assert!(system.register_effect(effect.as_bytes()));
    system
}

fn instant(count: u32) -> ParticleSystem {
    system(&format!(
        r#""minecraft:emitter_rate_instant":{{"num_particles":{count}}}"#
    ))
}

/// Spawns one emitter, steps once and returns how many particles that step added.
fn emit(system: &mut ParticleSystem, manual_count: Option<u32>) -> usize {
    let before = system.live_particles();
    system
        .spawn(&SpawnRequest {
            effect: "thin".into(),
            manual_count,
            ..SpawnRequest::default()
        })
        .unwrap();
    system.tick(0.01, &EmptyWorld);
    system.live_particles() - before
}

#[test]
fn single_particle_sites_keep_one_in_stride() {
    for (stride, expected) in [(0, 16), (1, 16), (2, 8), (3, 16), (8, 2)] {
        let mut system = instant(1);
        system.set_emission_stride(stride);
        let total: usize = (0..16).map(|_| emit(&mut system, None)).sum();
        assert_eq!(total, expected, "stride {stride}");
    }
}

#[test]
fn bursts_carry_the_remainder_until_stride_changes_or_clear() {
    let mut system = instant(12);
    system.set_emission_stride(8);
    assert_eq!(emit(&mut system, None), 1);
    system.set_emission_stride(8);
    assert_eq!(emit(&mut system, None), 2, "same stride keeps the count");
    assert_eq!(emit(&mut system, None), 1);
    system.clear();
    assert_eq!(emit(&mut system, None), 1, "clear restarts the count");
    system.set_emission_stride(2);
    assert_eq!(emit(&mut system, None), 6);
    system.set_emission_stride(1);
    assert_eq!(emit(&mut system, None), 12);
}

#[test]
fn steady_and_manual_rates_are_thinned() {
    let mut steady =
        system(r#""minecraft:emitter_rate_steady":{"spawn_rate":100,"max_particles":1000}"#);
    steady.set_emission_stride(2);
    steady
        .spawn(&SpawnRequest {
            effect: "thin".into(),
            ..SpawnRequest::default()
        })
        .unwrap();
    for _ in 0..8 {
        steady.tick(0.03125, &EmptyWorld);
    }
    assert_eq!(steady.live_particles(), 12);

    let mut manual = system(r#""minecraft:emitter_rate_manual":{"max_particles":100}"#);
    manual.set_emission_stride(8);
    assert_eq!(emit(&mut manual, Some(7)), 0);
    assert_eq!(emit(&mut manual, Some(9)), 2);
}

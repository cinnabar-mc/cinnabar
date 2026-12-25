use super::{
    tests::{EFFECT, view},
    *,
};
use crate::{ParticleMaterials, emitter::SpawnRequest, world::EmptyWorld};

/// Custom blends follow the additive instances, one far-to-near run per blend mode.
#[test]
fn pack_declared_blends_draw_in_their_own_runs() {
    use assets::entity::material::EntityMaterialBlendFactor as Factor;

    let materials = ParticleMaterials::from_files([serde_json::json!({"materials": {
        "version": "1.0.0",
        "tint:particles_blend": {"blendSrc": "DestColor", "blendDst": "SourceColor"},
        "darken:particles_blend": {"blendSrc": "DestColor", "blendDst": "Zero"},
    }})]);
    let mut system = ParticleSystem::default().with_materials(materials);
    for (index, material) in ["tint", "particles_add", "darken"].into_iter().enumerate() {
        let effect = EFFECT
            .replace("particles_alpha", material)
            .replace("minecraft:quad", &format!("test:{material}"));
        assert!(system.register_effect(effect.as_bytes()));
        for depth in [4.0, 6.0] {
            system.spawn(&SpawnRequest {
                effect: format!("test:{material}"),
                position: [index as f32, 0.0, -depth],
                ..SpawnRequest::default()
            });
        }
    }
    system.tick(0.02, &EmptyWorld);
    let lists = system.build_draw(&view(), &EmptyWorld);
    assert!(lists.opaque.is_empty() && lists.blend.is_empty());
    let blend = |destination| ParticleBlend {
        source: Factor::DestColor,
        destination,
    };
    let mut runs = lists.custom_blends.clone();
    runs.sort_by_key(|run| run.0.destination == Factor::Zero);
    assert_eq!(
        runs,
        [(blend(Factor::SourceColor), 2), (blend(Factor::Zero), 2)]
    );
    let columns: Vec<_> = lists.add.iter().map(|quad| quad.center_light[0]).collect();
    let expected = if lists.custom_blends[0].0 == blend(Factor::Zero) {
        [1.0, 1.0, 2.0, 2.0, 0.0, 0.0]
    } else {
        [1.0, 1.0, 0.0, 0.0, 2.0, 2.0]
    };
    assert_eq!(columns, expected);
    assert!(
        lists
            .add
            .chunks(2)
            .all(|run| run[0].center_light[2] < run[1].center_light[2])
    );
}

use super::parse_pack_json;
use assets::{ParticleEffectFile, ParticleTexture, RuntimeParticleAssets};
use pack_runtime::pack_textures::DecodedTexture;
use resource_pack::LayeredPackView;
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

/// Rebuilds particle effects and their referenced textures from the base plus winning layers.
/// Actor effects resolve through client entities merged over the `vanilla` ones.
pub(super) fn prepare_particles(
    view: &LayeredPackView,
    base: Option<&RuntimeParticleAssets>,
    vanilla: Option<&assets::VanillaEntityRefs>,
) -> ::particles::ParticleSystem {
    let mut effects: BTreeMap<Box<str>, ParticleEffectFile> = base
        .into_iter()
        .flat_map(RuntimeParticleAssets::effects)
        .map(|effect| (effect.identifier.clone(), effect.clone()))
        .collect();
    let mut textures: BTreeMap<Box<str>, ParticleTexture> = base
        .into_iter()
        .flat_map(RuntimeParticleAssets::textures)
        .map(|texture| (texture.path.clone(), texture.clone()))
        .collect();
    let mut effect_bytes: usize = effects.values().map(|effect| effect.bytes.len()).sum();
    let texture_bytes: usize = textures.values().map(|texture| texture.rgba8.len()).sum();
    let materials = particle_materials(view);
    // Only a valid later declaration replaces an effect from the base or an earlier entry.
    let files = view.read_archive_files(
        "particles/",
        ".json",
        assets::MAX_PARTICLE_EFFECT_BYTES as u64,
    );
    for (_, bytes) in super::bounded_json(files) {
        let Some(root) = parse_pack_json(&bytes) else {
            continue;
        };
        let Some(identifier) = root["particle_effect"]["description"]["identifier"].as_str() else {
            continue;
        };
        let previous = effects.get(identifier);
        if identifier.is_empty()
            || identifier.len() > assets::MAX_PARTICLE_KEY_BYTES
            || (effects.len() >= assets::MAX_PARTICLE_EFFECTS && previous.is_none())
        {
            continue;
        }
        let next_bytes =
            effect_bytes - previous.map_or(0, |effect| effect.bytes.len()) + bytes.len();
        if !effects_fit(
            next_bytes,
            texture_bytes,
            assets::MAX_PARTICLE_CARRIER_BYTES,
        ) || (previous.is_some() && !::particles::is_valid_effect(&bytes, &materials))
        {
            continue;
        }
        effect_bytes = next_bytes;
        effects.insert(
            identifier.into(),
            ParticleEffectFile {
                identifier: identifier.into(),
                bytes,
            },
        );
    }
    prepare_textures(
        &effects,
        &mut textures,
        effect_bytes,
        texture_bytes,
        |path| {
            pack_runtime::pack_textures::decode_pack_texture_with_policy(
                view,
                path,
                assets::texture::policy::device_policy(),
                true,
            )
        },
    );
    let textures: Vec<_> = textures.into_values().collect();
    let effects: Vec<_> = effects.into_values().collect();
    let identity = base.map_or_else(
        || Sha256::digest(b"Cinnabar optional particle layer").into(),
        RuntimeParticleAssets::source_manifest_sha256,
    );
    match RuntimeParticleAssets::from_parts(identity, textures, effects) {
        Ok(assets) => {
            let mut system =
                ::particles::ParticleSystem::from_assets_with_materials(&assets, materials);
            // Choosing among vanilla's versions would make every manifest a reload dependency, so
            // an entity no layer changes keeps the names of all of them.
            for version in vanilla
                .into_iter()
                .flat_map(|vanilla| vanilla.entities.values().flatten())
            {
                system.actor_bindings.extend_entity(version);
            }
            for entity in pack_runtime::entity_pack::collect::client_entities(view, vanilla) {
                system.actor_bindings.insert_entity(&entity);
            }
            for (_, bytes) in super::layered_json(view, "animation_controllers/") {
                if let Some(root) = parse_pack_json(&bytes) {
                    system.actor_bindings.insert_controllers(&root);
                }
            }
            for (_, bytes) in super::layered_json(view, "animations/") {
                if let Some(root) = parse_pack_json(&bytes) {
                    system.actor_bindings.insert_animations(&root);
                }
            }
            if system.actor_bindings.unsupported > 0 {
                bevy::log::warn!(
                    unsupported = system.actor_bindings.unsupported,
                    "optional actor particle bindings contain unsupported fragments"
                );
            }
            system
        }
        Err(error) => {
            bevy::log::warn!(%error, "optional particle layers ignored");
            match base {
                Some(base) => {
                    ::particles::ParticleSystem::from_assets_with_materials(base, materials)
                }
                None => ::particles::ParticleSystem::default().with_materials(materials),
            }
        }
    }
}

/// Resolves the particle materials the active packs declare.
fn particle_materials(view: &LayeredPackView) -> ::particles::ParticleMaterials {
    ::particles::ParticleMaterials::from_files(
        view.read_layers(::particles::PARTICLE_MATERIAL_PATH)
            .iter()
            .filter_map(|bytes| parse_pack_json(bytes)),
    )
}

/// Checks effect admission against the retained texture payload.
fn effects_fit(effect_bytes: usize, texture_bytes: usize, limit: usize) -> bool {
    effect_bytes
        .checked_add(texture_bytes)
        .is_some_and(|total| total <= limit)
}

/// Resolves referenced textures while retaining the shared catalog budget.
fn prepare_textures(
    effects: &BTreeMap<Box<str>, ParticleEffectFile>,
    textures: &mut BTreeMap<Box<str>, ParticleTexture>,
    effect_bytes: usize,
    mut texture_bytes: usize,
    mut decode: impl FnMut(&str) -> Option<DecodedTexture>,
) {
    let mut attempted = BTreeSet::new();
    let policy = assets::texture::policy::device_policy();
    let mut plan = ::particles::ParticleTexturePlan::new(textures, policy);
    for effect in effects.values() {
        let Some(root) = parse_pack_json(&effect.bytes) else {
            continue;
        };
        let Some(path) =
            root["particle_effect"]["description"]["basic_render_parameters"]["texture"].as_str()
        else {
            continue;
        };
        let textures = plan.textures();
        if path.is_empty()
            || path.len() > assets::MAX_PARTICLE_KEY_BYTES
            || (textures.len() >= assets::MAX_PARTICLE_TEXTURES && !textures.contains_key(path))
        {
            continue;
        }
        if !attempted.insert(path.to_owned()) {
            continue;
        }
        if let Some(mut texture) = decode(path) {
            // Keep authored atlas rectangles; oversized strips upload as their first frame.
            if texture.width.max(texture.height) > policy.max_side() {
                texture.retain_first_strip_frame();
            }
            let next_bytes = texture_bytes
                - textures.get(path).map_or(0, |texture| texture.rgba8.len())
                + texture.rgba8.len();
            if next_bytes + effect_bytes > assets::MAX_PARTICLE_CARRIER_BYTES {
                continue;
            }
            let replacement = ParticleTexture {
                path: path.into(),
                width: texture.width,
                height: texture.height,
                rgba8: Arc::from(texture.rgba8),
            };
            if plan.try_insert(replacement) {
                texture_bytes = next_bytes;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use assets::entity::material::EntityMaterialBlendFactor as Factor;

    #[test]
    fn large_pack_reload_keeps_late_effects_and_higher_layers() {
        let names: Vec<_> = (0..=resource_pack::MAX_WINNING_FILES)
            .map(|i| format!("particles/{i:05}.json"))
            .collect();
        let effects: Vec<_> = (0..names.len())
            .map(|i| TINTED.replace("test:tint", &format!("test:effect_{i}")))
            .collect();
        let lower: Vec<_> = names
            .iter()
            .zip(&effects)
            .map(|(path, effect)| (path.as_str(), effect.as_bytes()))
            .collect();
        let packs =
            super::super::tests::stack(&[&lower, &[("particles/tint.json", TINTED.as_bytes())]]);
        let system = prepare_particles(&packs, None, None);
        for i in 0..names.len() {
            assert!(system.has_effect(&format!("test:effect_{i}")), "effect {i}");
        }
        assert!(system.has_effect("test:tint"));
    }

    #[test]
    fn duplicate_particle_ids_follow_zip_order_and_invalidate_reloads() {
        use pack_runtime::reload_diff::{Changes, Dependencies, Subscriber, compile};
        use resource_pack::PackAdmission;

        let double = TINTED.replace(r#""num_particles":1"#, r#""num_particles":2"#);
        let a = ("particles/a.json", TINTED.as_bytes());
        let z = ("particles/z.json", double.as_bytes());
        let before = super::super::tests::view(&[a, z]).shared_stack();
        let after = super::super::tests::view(&[z, a]);
        let mut dependencies = Dependencies::default();
        let initial = compile(Subscriber::Particles, &before, &mut dependencies, |view| {
            prepare_particles(view, None, None)
        });
        let count = |mut system: ::particles::ParticleSystem| {
            system
                .spawn(&::particles::SpawnRequest {
                    effect: "test:tint".into(),
                    ..Default::default()
                })
                .unwrap();
            system.tick(0.02, &::particles::EmptyWorld);
            system.live_particles()
        };
        assert_eq!(count(initial), 2);
        let layered = super::super::tests::stack(&[&[z], &[a]]);
        assert_eq!(count(prepare_particles(&layered, None, None)), 1);
        assert_eq!(count(prepare_particles(&after, None, None)), 1);
        let previous = PackAdmission::Validated(before);
        assert!(Changes::between(after.stack(), Some((&previous, &dependencies))).particles);
    }

    #[test]
    fn invalid_last_particle_in_zip_keeps_the_valid_effect() {
        let invalid = TINTED.replace(r#""max_lifetime":1"#, r#""max_lifetime":[]"#);
        let view = super::super::tests::view(&[
            ("particles/a.json", TINTED.as_bytes()),
            ("particles/b.json", invalid.as_bytes()),
        ]);
        assert!(prepare_particles(&view, None, None).has_effect("test:tint"));
    }

    #[test]
    fn pack_animations_schedule_their_effects() {
        let view = super::super::tests::view(&[
            (
                "entity/gun.json",
                br#"{"minecraft:client_entity":{"description":{"identifier":"test:gun","sound_effects":{"shot":"gun.shot"}}}}"#,
            ),
            (
                "animations/gun.json",
                br#"{"animations":{"animation.fire":{"sound_effects":{"0.25":{"effect":"shot"}}}}}"#,
            ),
        ]);
        let system = prepare_particles(&view, None, None);
        let effects = system
            .actor_bindings
            .clip_effects("test:gun", "animation.fire", 0.0, 1.0);
        assert_eq!(effects.count(), 1);
    }

    /// A pack that only retextures an entity must not silence the effects named below it.
    #[test]
    fn entity_effect_names_survive_a_texture_only_layer_and_come_from_vanilla() {
        let entity = |identifier: &str, field: &str, value: &str| {
            serde_json::json!({
                "format_version": "1.10.0",
                "minecraft:client_entity": {"description": {
                    "identifier": identifier,
                    field: {"shot": value},
                }},
            })
        };
        let named = entity("test:gun", "sound_effects", "gun.shot").to_string();
        let retextured = entity("test:gun", "textures", "textures/gun").to_string();
        let retextured_mob = entity("minecraft:cow", "textures", "textures/cow").to_string();
        let animation =
            br#"{"animations":{"animation.fire":{"sound_effects":{"0.25":{"effect":"shot"}}}}}"#;
        let view = super::super::tests::stack(&[
            &[
                ("entity/gun.json", named.as_bytes()),
                ("animations/gun.json", animation),
            ],
            &[
                ("entity/gun.json", retextured.as_bytes()),
                ("entity/cow.json", retextured_mob.as_bytes()),
            ],
        ]);
        let mut vanilla = assets::VanillaEntityRefs::new();
        for (identifier, sound) in [
            ("minecraft:cow", "mob.cow.say"),
            ("minecraft:pig", "mob.pig.say"),
        ] {
            let version = entity(identifier, "sound_effects", sound);
            vanilla.entities.insert(identifier.into(), vec![version]);
        }
        let system = prepare_particles(&view, None, Some(&vanilla));
        for identifier in ["test:gun", "minecraft:cow", "minecraft:pig"] {
            let effects =
                system
                    .actor_bindings
                    .clip_effects(identifier, "animation.fire", 0.0, 1.0);
            assert_eq!(effects.count(), 1, "{identifier}");
        }
    }

    #[test]
    fn oversized_particle_strips_keep_the_first_square_on_both_axes() {
        let effect = br#"{"particle_effect":{"description":{"identifier":"test:strip","basic_render_parameters":{"texture":"textures/particle/strip"}}}}"#;
        for (width, height) in [(8192, 64), (64, 8192)] {
            let image = image::RgbaImage::from_fn(width, height, |x, y| {
                image::Rgba([x as u8, y as u8, 7, 255])
            });
            let mut png = std::io::Cursor::new(Vec::new());
            image.write_to(&mut png, image::ImageFormat::Png).unwrap();
            let view = super::super::tests::view(&[
                ("particles/strip.json", effect),
                ("textures/particle/strip.png", png.get_ref()),
            ]);
            let system = prepare_particles(&view, None, None);
            let atlas = system.atlas();
            let placement = atlas.placement("textures/particle/strip").unwrap();
            assert_eq!([placement.width, placement.height], [64; 2]);
            for y in 0..64 {
                for x in 0..64 {
                    let offset =
                        (((placement.y + y) * atlas.side() + placement.x + x) * 4) as usize;
                    assert_eq!(
                        &atlas.pixels()[offset..offset + 4],
                        &[x as u8, y as u8, 7, 255]
                    );
                }
            }
        }
    }

    #[test]
    fn hd_particle_override_retains_pixels_and_bad_override_keeps_the_base() {
        let path = "textures/particle/particles";
        let bytes: Arc<[u8]> = Arc::from(br#"{"particle_effect":{"description":{"identifier":"test:particle","basic_render_parameters":{"texture":"textures/particle/particles"}}}}"#.as_slice());
        let base = RuntimeParticleAssets::decode(
            &assets::encode_particle_catalog(
                [1; 32],
                &[ParticleTexture {
                    path: path.into(),
                    width: 16,
                    height: 16,
                    rgba8: vec![7; 16 * 16 * 4].into(),
                }],
                &[ParticleEffectFile {
                    identifier: "test:particle".into(),
                    bytes,
                }],
            )
            .unwrap(),
        )
        .unwrap();
        for (width, height, admitted) in [
            (2048, 2048, true),
            (128, 64, true),
            (64, 128, true),
            (2048, 4096, false),
            (1024, 4096, false),
        ] {
            let image = image::RgbaImage::from_pixel(width, height, image::Rgba([91, 73, 57, 255]));
            let mut png = std::io::Cursor::new(Vec::new());
            image.write_to(&mut png, image::ImageFormat::Png).unwrap();
            let view =
                super::super::tests::view(&[("textures/particle/particles.png", png.get_ref())]);
            if (width, height) == (1024, 4096) {
                assert!(
                    pack_runtime::pack_textures::decode_pack_texture_with_policy(
                        &view,
                        path,
                        assets::texture::policy::device_policy(),
                        false,
                    )
                    .is_some(),
                    "the fallback case must pass source-image admission"
                );
            }
            let system = prepare_particles(&view, Some(&base), None);
            let placement = system.atlas().placement(path).unwrap();
            assert_eq!(
                [placement.width, placement.height],
                if admitted { [width, height] } else { [16; 2] }
            );
            let offset = ((placement.y * system.atlas().side() + placement.x) * 4) as usize;
            assert_eq!(
                &system.atlas().pixels()[offset..offset + 4],
                if admitted {
                    &[91, 73, 57, 255]
                } else {
                    &[7; 4]
                }
            );
        }
        let restored = prepare_particles(&super::super::tests::view(&[]), Some(&base), None);
        assert_eq!(restored.atlas().placement(path).unwrap().width, 16);
    }

    /// One particle drawn with the pack-declared material `tint`.
    const TINTED: &str = r#"{"particle_effect":{"description":{"identifier":"test:tint","basic_render_parameters":{"material":"tint","texture":"textures/none"}},"components":{"minecraft:emitter_lifetime_once":{"active_time":1},"minecraft:emitter_rate_instant":{"num_particles":1},"minecraft:emitter_shape_point":{},"minecraft:particle_lifetime_expression":{"max_lifetime":1},"minecraft:particle_appearance_billboard":{"size":[1,1]}}}}"#;

    /// Spawns [`TINTED`] and returns the pack-chosen blends it draws with.
    fn tinted_blends(
        mut system: ::particles::ParticleSystem,
    ) -> Vec<(::particles::ParticleBlend, u32)> {
        let spawned = system.spawn(&::particles::SpawnRequest {
            effect: "test:tint".into(),
            position: [0.0, 0.0, -5.0],
            ..Default::default()
        });
        assert!(spawned.is_some());
        system.tick(0.02, &::particles::EmptyWorld);
        let view = ::particles::ParticleView {
            position: [0.0; 3],
            right: [1.0, 0.0, 0.0],
            up: [0.0, 1.0, 0.0],
            forward: [0.0, 0.0, -1.0],
            half_diagonal: 1.0,
        };
        system
            .build_draw(&view, &::particles::EmptyWorld)
            .custom_blends
    }

    /// The drawn factors need the lower pack's source and the higher pack's destination.
    #[test]
    fn a_higher_packs_particle_material_merges_over_a_lower_packs() {
        let path = ::particles::PARTICLE_MATERIAL_PATH;
        let lower = br#"{"materials":{"version":"1.0.0","tint:particles_blend":{"blendSrc":"DestColor","blendDst":"Zero"}}}"#;
        let higher = br#"{"materials":{"version":"1.0.0","tint:particles_blend":{"blendDst":"SourceColor"}}}"#;
        let packs = super::super::tests::stack(&[
            &[("particles/tint.json", TINTED.as_bytes()), (path, lower)],
            &[(path, higher)],
        ]);
        let merged = ::particles::ParticleBlend {
            source: Factor::DestColor,
            destination: Factor::SourceColor,
        };
        assert_eq!(
            tinted_blends(prepare_particles(&packs, None, None)),
            [(merged, 1)]
        );
    }

    /// Effects that fill the byte budget leave no room for the catalog's own headers.
    #[test]
    fn a_catalog_too_large_to_encode_keeps_the_packs_materials() {
        let filler: Arc<[u8]> = vec![b'x'; assets::MAX_PARTICLE_EFFECT_BYTES].into();
        let mut effects: Vec<_> = (1..assets::MAX_PARTICLE_CARRIER_BYTES / filler.len())
            .map(|index| ParticleEffectFile {
                identifier: format!("test:filler{index:03}").into(),
                bytes: Arc::clone(&filler),
            })
            .collect();
        effects.push(ParticleEffectFile {
            identifier: "test:tint".into(),
            bytes: Arc::from(TINTED.as_bytes()),
        });
        let base = RuntimeParticleAssets::decode(
            &assets::encode_particle_catalog([1; 32], &[], &effects).unwrap(),
        )
        .unwrap();
        let used: usize = effects.iter().map(|effect| effect.bytes.len()).sum();
        let mut last = TINTED.replace("test:tint", "test:last");
        let padding = assets::MAX_PARTICLE_CARRIER_BYTES - used - last.len();
        last.push_str(&" ".repeat(padding));
        let packs = super::super::tests::view(&[
            ("particles/last.json", last.as_bytes()),
            (
                ::particles::PARTICLE_MATERIAL_PATH,
                br#"{"materials":{"version":"1.0.0","tint:particles_blend":{"blendSrc":"One"}}}"#,
            ),
        ]);
        let system = prepare_particles(&packs, Some(&base), None);
        assert!(!system.has_effect("test:last"), "the catalog encoded");
        let glow = ::particles::ParticleBlend {
            source: Factor::One,
            destination: Factor::OneMinusSrcAlpha,
        };
        assert_eq!(tinted_blends(system), [(glow, 1)]);
    }

    #[test]
    fn actor_controller_particles_survive_pack_preparation() {
        let Some(view) = crate::local_pack::local_pack_view("CINNABAR_SERVER_PACK") else {
            eprintln!(
                "skipping actor_controller_particles_survive_pack_preparation: missing CINNABAR_SERVER_PACK NPC fixture"
            );
            return;
        };
        let system = prepare_particles(&view, None, None);
        assert!(system.has_effect("hivehub:game_wars"));
        let effects: Vec<_> = system
            .actor_bindings
            .effects_for(
                "hivehub:game_wars",
                "controller.animation.hive.hub.game.idle.particle",
                "default",
            )
            .map(|effect| (effect.identifier, effect.bound))
            .collect();
        assert_eq!(effects, [("hivehub:game_wars", true)]);
        let effects: Vec<_> = system
            .actor_bindings
            .effects_for(
                "hivehub:game_sky",
                "controller.animation.hive.hub.game.idle.particle",
                "default",
            )
            .map(|effect| (effect.identifier, effect.bound))
            .collect();
        assert_eq!(effects, [("hivehub:game_sky", true)]);
    }

    #[test]
    fn review_particle_effect_budget_includes_retained_textures() {
        assert!(!effects_fit(12, 24, 32));
        assert!(effects_fit(8, 24, 32));
    }

    #[test]
    fn review_shared_particle_texture_is_decoded_once() {
        let bytes: Arc<[u8]> = Arc::from(br#"{"particle_effect":{"description":{"basic_render_parameters":{"texture":"textures/shared"}}}}"#.as_slice());
        let effects = ["a", "b"]
            .into_iter()
            .map(|identifier| {
                (
                    identifier.into(),
                    ParticleEffectFile {
                        identifier: identifier.into(),
                        bytes: Arc::clone(&bytes),
                    },
                )
            })
            .collect();
        let mut calls = 0;
        prepare_textures(&effects, &mut BTreeMap::new(), 0, 0, |_| {
            calls += 1;
            Some(DecodedTexture {
                width: 1,
                height: 1,
                rgba8: vec![0; 4].into(),
            })
        });
        assert_eq!(calls, 1);
    }
}

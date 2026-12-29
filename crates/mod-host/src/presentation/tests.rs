use super::*;
use mod_render::retained::{self, Anchor, GeometrySpec, Vertex};

/// Builds a planet-sized camera-relative triangle using the canonical drawing store.
fn planet() -> Output {
    let mut store = retained::Store::default();
    let geometry = store
        .create_geometry(GeometrySpec::Triangles {
            vertices: [[-1., -1., 0.], [1., -1., 0.], [0., 1., 0.]]
                .map(|position| Vertex {
                    position,
                    color: [1.; 4],
                    uv: [0.; 2],
                    data: [0.; 4],
                })
                .to_vec(),
            indices: vec![0, 1, 2],
        })
        .unwrap();
    let instance = retained::Instance {
        geometry,
        material: None,
        clip: None,
        params: [0.; mod_api::materials::PARAMS],
        anchor: Anchor::Camera,
        transform: retained::Transform {
            translation: [0., 0., -20_000.],
            scale: [6000.; 3],
            ..Default::default()
        },
        tint: [1.; 4],
        depth: retained::Depth::Test,
        blend: retained::Blend::Premultiplied,
        width: 1.,
        width_mode: retained::WidthMode::World,
        join: retained::Join::Bevel,
        cap: retained::Cap::Butt,
    };
    store.create(instance, DrawingPermissions::ALL).unwrap();
    store.commit();
    Output {
        drawing: Snapshot::from_resources(store.snapshot()),
        time: Some(18_000),
        ..Default::default()
    }
}

/// Supplies a native connection with no terrain or actors; celestial drawing needs neither.
fn context() -> Context {
    Context {
        connection: 7,
        dimension: 0,
        ..Default::default()
    }
}

/// Grants the developer presentation adapters for bounded snapshot-transfer fixtures.
fn capabilities() -> server_experience::runtime::Capabilities {
    server_experience::runtime::Capabilities {
        scope: server_experience::manifest::Scope {
            permissions: server_experience::manifest::developer_permissions(),
            origins: Default::default(),
            memory_bytes: server_experience::policy::MAX_GUEST_MEMORY,
            gpu_bytes: server_experience::policy::MAX_GPU_BYTES,
            personal_mods: Default::default(),
        },
        assets: Default::default(),
        templates: Default::default(),
        channels: Default::default(),
        actions: Default::default(),
        max_message_bytes: server_experience::policy::MAX_MESSAGE_BYTES as u32,
    }
}

#[test]
fn asynchronous_triangle_allowance_is_shared_with_legacy_and_static_drawing() {
    let mut input = planet();
    input.scene.insert(
        1,
        server_experience::runtime::SceneObject::Mesh {
            asset: "legacy".into(),
            transform: [0., 0., 0., 0., 0., 0., 1., 1., 1., 1.],
            triangles: server_experience::policy::MAX_TRIANGLES - 3,
        },
    );
    let mut capabilities = capabilities();
    capabilities.assets.insert("legacy".into());
    let mut receiver = Receiver::default();
    let mut pending = Pending::new(&input, server_experience::policy::MAX_GUEST_MEMORY).unwrap();
    while let Some(chunk) = pending.take(4096) {
        receiver
            .receive(
                chunk,
                &capabilities,
                &context(),
                server_experience::policy::MAX_GUEST_MEMORY,
                0,
                |_| true,
            )
            .unwrap();
    }
    let output = receiver.output().0;
    assert_eq!(output.gpu_reservations[0].retained_triangle_limit, Some(3));
    assert_eq!(output.retained[0].static_triangle_work(), 1);
}

#[test]
fn legacy_snapshot_objects_require_scene_authority_and_owned_assets() {
    let input = Output {
        scene: BTreeMap::from([(
            1,
            server_experience::runtime::SceneObject::Quad {
                texture: "legacy".into(),
                transform: [0., 0., 0., 0., 0., 0., 1., 1., 1., 1.],
                size: [1.; 2],
            },
        )]),
        ..Default::default()
    };
    for (granted, owned) in [(false, true), (true, false), (true, true)] {
        let mut capabilities = capabilities();
        if !granted {
            capabilities
                .scope
                .permissions
                .remove(&server_experience::manifest::Permission::Scene);
        }
        if owned {
            capabilities.assets.insert("legacy".into());
        }
        let mut receiver = Receiver::default();
        let mut pending =
            Pending::new(&input, server_experience::policy::MAX_GUEST_MEMORY).unwrap();
        let result = receiver.receive(
            pending.take(4096).unwrap(),
            &capabilities,
            &context(),
            server_experience::policy::MAX_GUEST_MEMORY,
            0,
            |_| true,
        );
        assert_eq!(result.is_ok(), granted && owned);
        assert_eq!(receiver.scene().len(), usize::from(granted && owned));
        receiver.clear();
        assert!(receiver.scene().is_empty());
    }
}

#[test]
fn receiver_keeps_one_gpu_reservation_for_all_remapped_mask_owners() {
    let mut input = planet();
    for owner in [10, 20] {
        input.masks.push(mod_render::masks::Mask {
            subjects: Default::default(),
            handle: DrawingHandle {
                owner,
                generation: owner,
                slot: 1,
            },
            session: Default::default(),
            depth: mod_api::drawing::MaskDepth::Test,
            entities: Vec::new(),
            style: None,
            position: None,
        });
    }
    let mut receiver = Receiver::default();
    receiver
        .apply(input, DrawingPermissions::ALL, &context(), 8192, |_| true)
        .unwrap();
    let output = receiver.output().0;
    let [reservation] = output.gpu_reservations.as_slice() else {
        panic!("one bundle must keep one GPU reservation");
    };
    assert_eq!(reservation.ledger.limit(), 8192);
    assert_eq!(
        reservation.ledger.used(),
        0,
        "CPU snapshots allocate no GPU storage"
    );
    assert!(
        output
            .masks
            .iter()
            .all(|mask| reservation.owners.contains(&mask.handle.owner))
    );
}

#[test]
fn retired_geometry_reservation_expires_without_another_guest_snapshot() {
    let mut receiver = Receiver::default();
    receiver
        .apply(planet(), DrawingPermissions::ALL, &context(), 8192, |_| {
            true
        })
        .unwrap();
    let ledger = receiver.output().0.gpu_reservations[0].ledger.clone();
    let resident = ledger.allocate(4096, || Some(())).unwrap();
    receiver
        .apply(
            Output::default(),
            DrawingPermissions::ALL,
            &context(),
            8192,
            |_| true,
        )
        .unwrap();
    assert_eq!(receiver.output().0.gpu_reservations[0].ledger, ledger);
    assert_eq!(ledger.used(), 4096);
    let revision = receiver.output().1;
    drop(resident);
    assert_eq!(ledger.used(), 0);
    assert_eq!(
        receiver.output().1,
        revision,
        "allocation release needs no new snapshot"
    );
}

#[test]
fn entity_only_snapshots_keep_live_actor_handles_beyond_nearest_candidates() {
    let mut receiver = Receiver::default();
    let actor = retained::EntityKey {
        session: 7,
        dimension: 0,
        runtime_id: 5,
        spawn_revision: 1,
    };
    let id = DrawingHandle {
        owner: 3,
        generation: 1,
        slot: 1,
    };
    let context = Context {
        live: vec![actor],
        ..context()
    };
    let input = Output {
        drawing: Snapshot {
            entities: vec![(id, actor)],
            ..Default::default()
        },
        ..Default::default()
    };
    receiver
        .apply(input.clone(), DrawingPermissions::ALL, &context, 0, |_| {
            true
        })
        .unwrap();
    let resources = &receiver.output().0.retained[0];
    assert_eq!(
        resources.entities.values().copied().collect::<Vec<_>>(),
        vec![actor]
    );
    let token = *resources.entities.keys().next().unwrap();
    receiver
        .apply(input, DrawingPermissions::ALL, &context, 0, |_| true)
        .unwrap();
    assert_eq!(receiver.output().0.retained[0].entities[&token], actor);
}

#[test]
fn bundle_planet_and_environment_require_drawing_authority() {
    let mut receiver = Receiver::default();
    assert!(
        receiver
            .apply(planet(), Default::default(), &context(), u64::MAX, |_| true)
            .is_err()
    );
    assert!(receiver.output().0.retained.is_empty());
    receiver
        .apply(
            planet(),
            DrawingPermissions::ALL,
            &context(),
            u64::MAX,
            |_| true,
        )
        .unwrap();
    assert_eq!(receiver.output().0.retained[0].instances.len(), 1);
    assert_eq!(receiver.time, Some(18_000));
}

#[test]
fn invalid_output_preserves_the_previous_scene() {
    let mut receiver = Receiver::default();
    receiver
        .apply(
            planet(),
            DrawingPermissions::ALL,
            &context(),
            u64::MAX,
            |_| true,
        )
        .unwrap();
    let revision = receiver.output().1;
    let mut invalid = planet();
    invalid.drawing.geometry[0].1 = GeometrySpec::Triangles {
        vertices: Vec::new(),
        indices: vec![u32::MAX],
    };
    assert!(
        receiver
            .apply(
                invalid,
                DrawingPermissions::ALL,
                &context(),
                u64::MAX,
                |_| true
            )
            .is_err()
    );
    assert_eq!(receiver.output().1, revision);
}

#[test]
fn helper_tokens_cannot_collide_and_unchanged_geometry_stays_shared() {
    let input = planet();
    let mut a = Receiver::default();
    let mut b = Receiver::default();
    a.apply(
        input.clone(),
        DrawingPermissions::ALL,
        &context(),
        u64::MAX,
        |_| true,
    )
    .unwrap();
    b.apply(
        input.clone(),
        DrawingPermissions::ALL,
        &context(),
        u64::MAX,
        |_| true,
    )
    .unwrap();
    let before = a.output().0.retained[0]
        .geometry
        .values()
        .next()
        .unwrap()
        .clone();
    let owner = a.output().0.retained[0]
        .geometry
        .keys()
        .next()
        .unwrap()
        .owner;
    assert_ne!(
        owner,
        b.output().0.retained[0]
            .geometry
            .keys()
            .next()
            .unwrap()
            .owner
    );
    a.apply(input, DrawingPermissions::ALL, &context(), u64::MAX, |_| {
        true
    })
    .unwrap();
    assert!(Arc::ptr_eq(
        &before,
        a.output().0.retained[0].geometry.values().next().unwrap()
    ));
    let weak = Arc::downgrade(&before);
    drop(before);
    drop(a);
    assert!(weak.upgrade().is_none());
}

#[test]
fn serialized_drawing_rechecks_topology_and_elevated_grants() {
    let input = planet();
    let bytes = serde_json::to_vec(&input).unwrap();
    let mut input: Output = serde_json::from_slice(&bytes).unwrap();
    input.drawing.instances[0].1.depth = retained::Depth::Always;
    let mut receiver = Receiver::default();
    assert!(
        receiver
            .apply(
                input,
                DrawingPermissions {
                    world_draw: true,
                    ..Default::default()
                },
                &context(),
                u64::MAX,
                |_| true
            )
            .is_err()
    );
}

#[test]
fn large_scenes_stream_within_callback_limits_and_publish_only_when_complete() {
    let mut input = planet();
    input.passes.push(Pass {
        name: "long".into(),
        order: 0,
        source: format!(
            "//{}\nfn effect(uv: vec2<f32>) -> vec3<f32> {{ return scene(uv); }}",
            "original annotation ".repeat(600)
        ),
        enabled: true,
        params: [0.; mod_api::MAX_PASS_PARAMS],
        masks: Vec::new(),
    });
    let (id, mut geometry) = input.drawing.geometry[0].clone();
    if let GeometrySpec::Triangles { vertices, indices } = &mut geometry {
        vertices.extend(vertices.clone());
        indices.extend([3, 4, 5]);
    }
    for slot in 1000..1200 {
        input
            .drawing
            .geometry
            .push((DrawingHandle { slot, ..id }, geometry.clone()));
    }
    assert!(serde_json::to_vec(&input).unwrap().len() > server_experience::policy::MAX_HOST_OUTPUT);
    let mut pending = Pending::new(&input, server_experience::policy::MAX_GUEST_MEMORY).unwrap();
    let mut receiver = Receiver::default();
    let mut pieces = 0;
    while let Some(chunk) = pending.take(512) {
        assert!(
            serde_json::to_vec(&chunk).unwrap().len() <= server_experience::policy::MAX_HOST_OUTPUT
        );
        pieces += 1;
        let complete = pending.complete();
        receiver
            .receive(
                chunk,
                &capabilities(),
                &context(),
                server_experience::policy::MAX_GUEST_MEMORY,
                u64::MAX,
                |_| true,
            )
            .unwrap();
        if !complete {
            assert!(receiver.output().0.retained.is_empty());
        } else {
            break;
        }
    }
    assert!(pieces > 1);
    assert_eq!(receiver.output().0.retained[0].instances.len(), 1);
    assert_eq!(receiver.output().0.passes.len(), 1);
    let output = receiver.output().0;
    assert_eq!(
        mod_render::GpuReservation::ledger_for_pass(
            &output.gpu_reservations,
            output.passes[0].revision
        ),
        Some(&output.gpu_reservations[0].ledger)
    );
}

#[test]
fn partial_transfers_deny_overflow_and_release_their_memory_on_teardown() {
    let mut receiver = Receiver::default();
    let excessive = Chunk {
        revision: 1,
        offset: 0,
        total: 1000,
        bytes: vec![1; 8],
    };
    assert!(
        receiver
            .receive(excessive, &capabilities(), &context(), 16, u64::MAX, |_| {
                true
            })
            .is_err()
    );
    let mut pending = Pending::new(&planet(), server_experience::policy::MAX_GUEST_MEMORY).unwrap();
    receiver
        .receive(
            pending.take(32).unwrap(),
            &capabilities(),
            &context(),
            server_experience::policy::MAX_GUEST_MEMORY,
            u64::MAX,
            |_| true,
        )
        .unwrap();
    let mut out_of_order = pending.take(32).unwrap();
    out_of_order.offset += 1;
    assert!(
        receiver
            .receive(
                out_of_order,
                &capabilities(),
                &context(),
                server_experience::policy::MAX_GUEST_MEMORY,
                u64::MAX,
                |_| true
            )
            .is_err()
    );
    assert!(receiver.output().0.retained.is_empty());
    drop(receiver);
}

/// Places the same admitted topology repeatedly without duplicating GPU geometry.
fn placements(mut output: Output, count: usize) -> Output {
    let (handle, instance) = output.drawing.instances[0].clone();
    output.drawing.instances = (0..count)
        .map(|index| {
            (
                DrawingHandle {
                    slot: handle.slot + index as u64,
                    ..handle
                },
                instance.clone(),
            )
        })
        .collect();
    output
}

#[test]
fn bundle_triangle_budget_counts_expanded_lines_per_placement() {
    let mut input = planet();
    input.drawing.geometry[0].1 = GeometrySpec::Polyline {
        vertices: (0..100)
            .map(|index| Vertex {
                position: [index as f32 / 100., 0., 0.],
                color: [1.; 4],
                uv: [0.; 2],
                data: [0.; 4],
            })
            .collect(),
        closed: false,
    };
    let mut receiver = Receiver::default();
    receiver
        .apply(
            input.clone(),
            DrawingPermissions::ALL,
            &context(),
            u64::MAX,
            |_| true,
        )
        .unwrap();
    let revision = receiver.output().1;
    let error = receiver
        .apply(
            placements(input, 101),
            DrawingPermissions::ALL,
            &context(),
            u64::MAX,
            |_| true,
        )
        .unwrap_err();
    assert!(error.to_string().contains("budget exceeded"));
    assert_eq!(receiver.output().1, revision);
}

#[test]
fn bundle_triangle_budget_combines_retained_and_immediate_geometry() {
    let mut input = planet();
    let GeometrySpec::Triangles { indices, .. } = &mut input.drawing.geometry[0].1 else {
        unreachable!()
    };
    *indices = [0, 1, 2]
        .into_iter()
        .cycle()
        .take(server_experience::policy::MAX_TRIANGLES as usize / 2 * 3)
        .collect();
    let input = placements(input, 2);
    let mut receiver = Receiver::default();
    receiver
        .apply(
            input.clone(),
            DrawingPermissions::ALL,
            &context(),
            u64::MAX,
            |_| true,
        )
        .unwrap();
    let revision = receiver.output().1;
    let mut input = input;
    input.primitives.beams.push(mod_render::Beam {
        start: [0.; 3],
        end: [1.; 3],
        width: 1.,
        color: [1.; 4],
        intensity: 1.,
    });
    let error = receiver
        .apply(input, DrawingPermissions::ALL, &context(), u64::MAX, |_| {
            true
        })
        .unwrap_err();
    assert!(error.to_string().contains("budget exceeded"));
    assert_eq!(receiver.output().1, revision);
}

#[test]
fn retirement_keeps_resident_and_immediate_geometry_charged() {
    let mut receiver = Receiver::default();
    receiver
        .apply(planet(), DrawingPermissions::ALL, &context(), 8192, |_| {
            true
        })
        .unwrap();
    let ledger = receiver.output().0.gpu_reservations[0].ledger.clone();
    let retained = ledger.allocate(1024, || Some(())).unwrap();
    let immediate = ledger.allocate(2048, || Some(())).unwrap();
    receiver.clear();
    receiver
        .apply(planet(), DrawingPermissions::ALL, &context(), 8192, |_| {
            true
        })
        .unwrap();
    assert_eq!(receiver.output().0.gpu_reservations[0].ledger, ledger);
    assert_eq!(ledger.used(), 3072);
    drop(retained);
    assert_eq!(ledger.used(), 2048);
    drop(immediate);
    assert_eq!(ledger.used(), 0);
}

#[test]
fn culled_mask_membership_survives_an_unrelated_publication() {
    let actor = mod_api::drawing::MaskEntity {
        connection: 7,
        dimension: 0,
        runtime_id: 5,
        spawn_revision: 1,
    };
    let visible = Context {
        targets: vec![(actor, 36)],
        ..context()
    };
    let mut input = Output::default();
    input.masks.push(mod_render::masks::Mask {
        subjects: Default::default(),
        handle: DrawingHandle {
            owner: 1,
            generation: 1,
            slot: 1,
        },
        session: Default::default(),
        depth: mod_api::drawing::MaskDepth::Test,
        entities: vec![actor],
        style: None,
        position: None,
    });
    let mut receiver = Receiver::default();
    receiver
        .apply(
            input.clone(),
            DrawingPermissions::ALL,
            &context(),
            u64::MAX,
            |_| false,
        )
        .unwrap();
    assert!(receiver.output().0.masks[0].entities.is_empty());
    assert_eq!(receiver.stale_references, 1);
    receiver
        .apply(
            input.clone(),
            DrawingPermissions::ALL,
            &visible,
            u64::MAX,
            |_| true,
        )
        .unwrap();
    input.time = Some(18_000);
    receiver
        .apply(input, DrawingPermissions::ALL, &context(), u64::MAX, |_| {
            true
        })
        .unwrap();
    // Returning coverage uses the retained incarnation without another helper publication.
    let mask = &receiver.output().0.masks[0];
    assert!(mask.authorized());
    assert_eq!(mask.entities, [actor]);
    assert!(
        visible
            .targets
            .iter()
            .any(|(key, _)| mask.entities.contains(key))
    );
    assert!(!mask.entities.contains(&mod_api::drawing::MaskEntity {
        spawn_revision: 2,
        ..actor
    }));
}

#[test]
fn actor_admission_uses_liveness_instead_of_visible_or_published_evidence() {
    let key = retained::EntityKey {
        session: 7,
        dimension: 0,
        runtime_id: 5,
        spawn_revision: 1,
    };
    let target = mod_api::drawing::MaskEntity {
        connection: key.session,
        dimension: key.dimension,
        runtime_id: key.runtime_id,
        spawn_revision: key.spawn_revision,
    };
    let id = DrawingHandle {
        owner: 1,
        generation: 1,
        slot: 1,
    };
    let observed = Context {
        candidates: vec![key],
        live: vec![key],
        targets: vec![(target, 36)],
        ..context()
    };
    for mask in [false, true] {
        let mut input = Output::default();
        if mask {
            input.masks.push(mod_render::masks::Mask {
                subjects: Default::default(),
                handle: id,
                session: Default::default(),
                depth: mod_api::drawing::MaskDepth::Test,
                entities: vec![target],
                style: None,
                position: None,
            });
            input.passes.push(Pass {
                name: "masked".into(),
                order: 0,
                source: "fn effect(uv: vec2<f32>) -> vec3<f32> { return scene(uv); }".into(),
                enabled: true,
                params: [0.; mod_api::MAX_PASS_PARAMS],
                masks: vec![id],
            });
        } else {
            input.drawing.entities.push((id, key));
        }
        let mut receiver = Receiver::default();
        // A live actor needs no candidate, visible target or previous publication.
        receiver
            .apply(
                input.clone(),
                DrawingPermissions::ALL,
                &context(),
                u64::MAX,
                |actor| actor == key,
            )
            .unwrap();
        let revision = receiver.output().1;
        // Neither visible coverage nor previously published membership proves liveness.
        receiver
            .apply(input, DrawingPermissions::ALL, &observed, u64::MAX, |_| {
                false
            })
            .unwrap();
        assert_ne!(receiver.output().1, revision);
        assert_eq!(receiver.stale_references, 1);
        if mask {
            assert!(receiver.output().0.masks[0].entities.is_empty());
            assert_eq!(
                receiver.output().0.passes[0].masks,
                [receiver.output().0.masks[0].handle]
            );
        } else {
            assert!(receiver.output().0.retained.is_empty());
        }
    }
}

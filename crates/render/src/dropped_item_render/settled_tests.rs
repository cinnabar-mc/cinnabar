//! A settled scene keeps its prepared draws; every change to it reaches the same frame's draws.

use super::{upload_tests::item_world, *};
use bevy::ecs::system::RunSystemOnce;
use render_model::{
    DroppedItemInstance, DroppedItemSprite, DynamicLightRun, EquipmentRaster, TerrainItemInstance,
    TerrainItemTransition, dropped_item_transform,
};
use render_scene::DroppedItemRepublish;
use std::sync::Arc;

/// One frame's published inputs.
#[derive(Clone)]
struct Frame {
    revision: u64,
    models: Arc<[DroppedItemModel]>,
    instances: Vec<DroppedItemInstance>,
    terrain: Vec<TerrainItemInstance>,
    dynamic: Vec<ItemMeshVertex>,
    dynamic_light: Vec<DynamicLightRun>,
    daylight: f32,
    glint: Option<EquipmentRaster>,
    scroll: [f32; 3],
}

/// A square sprite whose cut-out texels change its mesh.
fn sprite(side: u32, holes: &[usize]) -> DroppedItemModel {
    let mut pixels = vec![200_u8; (side * side * 4) as usize];
    for texel in pixels.as_chunks_mut::<4>().0 {
        texel[3] = 255;
    }
    for hole in holes {
        pixels[hole * 4 + 3] = 0;
    }
    DroppedItemModel::Sprite(DroppedItemSprite {
        width: side,
        height: side,
        rgba8: Arc::from(pixels),
    })
}

fn raster(value: u8) -> EquipmentRaster {
    EquipmentRaster {
        width: 1,
        height: 1,
        rgba8: Arc::from([value; 4]),
    }
}

fn instance(model: u32, x: f32) -> DroppedItemInstance {
    DroppedItemInstance {
        model,
        world_from_item: dropped_item_transform([x, 64.0, 0.5], 0.0, 0.5),
        position_remainder: [0.0; 3],
        block_level: 3,
        sky_level: 12,
        overlay_rgba8: 0,
        glint: false,
    }
}

fn frame() -> Frame {
    Frame {
        revision: 1,
        models: Arc::from([sprite(2, &[]), sprite(4, &[5])]),
        instances: vec![instance(0, 0.0), instance(1, 1.0), instance(0, 2.0)],
        terrain: Vec::new(),
        dynamic: Vec::new(),
        dynamic_light: Vec::new(),
        daylight: 1.0,
        glint: Some(raster(90)),
        scroll: [0.1, 0.2, 1.0],
    }
}

/// A named edit of the published inputs.
type Change<'a> = (&'a str, &'a dyn Fn(&mut Frame));

/// Publishes into a main world and hands the scene to a render world only when it counts as
/// changed, then prepares it, as the client's extraction and render schedules do.
struct Client {
    main: World,
    render: World,
    prepare: Box<dyn System<In = (), Out = ()>>,
}

impl Client {
    fn new() -> Self {
        let mut main = World::new();
        main.init_resource::<DroppedItemScene>();
        let mut render = item_world();
        let mut prepare = Box::new(IntoSystem::into_system(prepare_items));
        prepare.initialize(&mut render);
        Self {
            main,
            render,
            prepare,
        }
    }

    fn prepare(&mut self) {
        self.prepare.run((), &mut self.render).unwrap();
    }

    /// Publishes and prepares one frame, checks its draws against `frame` and against a complete
    /// preparation of the same scene, and returns whether it uploaded anything.
    fn run(&mut self, frame: &Frame) -> bool {
        let next = frame.clone();
        self.main
            .run_system_once(move |mut scene: ResMut<DroppedItemScene>| {
                let mut scene = DroppedItemRepublish::new(&mut scene);
                scene.publish(
                    next.revision,
                    Arc::clone(&next.models),
                    &next.instances,
                    &next.dynamic,
                    &next.dynamic_light,
                    next.daylight,
                );
                scene.set_glint(next.glint.clone(), next.scroll);
                scene.publish_terrain_instances(1, &next.terrain);
            })
            .unwrap();
        if self.main.is_resource_changed::<DroppedItemScene>() {
            *self.render.resource_mut::<DroppedItemScene>() =
                self.main.resource::<DroppedItemScene>().clone();
        }
        self.main.clear_trackers();

        let uploads = self.render.resource::<ItemGpu>().upload_calls;
        self.prepare();
        let gpu = self.render.resource::<ItemGpu>();
        let uploaded = gpu.upload_calls != uploads;
        let drawn = !frame.instances.is_empty() || !frame.dynamic.is_empty();
        if drawn {
            let mut expected: Vec<_> = frame
                .instances
                .iter()
                .map(|item| {
                    let range = &gpu.ranges[item.model as usize];
                    let packed = glint::pack_instance(
                        item,
                        range.placement(gpu._atlas.as_ref().unwrap().width()),
                    );
                    (range.vertices.clone(), bytemuck::bytes_of(&packed).to_vec())
                })
                .collect();
            for (draw, packed) in gpu.draws.iter().zip(&gpu.instance_scratch) {
                let index = expected
                    .iter()
                    .position(|(vertices, bytes)| {
                        *vertices == draw.vertices && bytes == bytemuck::bytes_of(packed)
                    })
                    .expect("mesh and packed instance must move together");
                expected.swap_remove(index);
            }
            assert!(expected.is_empty());
            let environment = gpu.environment_bits.unwrap().map(f32::from_bits);
            assert_eq!(environment[0], frame.daylight);
            if frame.instances.iter().any(|instance| instance.glint) {
                assert_eq!(environment[1..], frame.scroll);
            }
        }
        assert_eq!(gpu.draws.len(), frame.instances.len());
        assert_eq!(gpu.dynamic_count as usize, frame.dynamic.len());
        assert!(Arc::ptr_eq(
            gpu.glint.as_ref().unwrap().pixels.as_ref().unwrap(),
            &frame.glint.as_ref().unwrap().rgba8
        ));

        let kept = prepared(gpu);
        self.render.resource_mut::<ItemGpu>().prepared = false;
        self.prepare();
        assert_eq!(kept, prepared(self.render.resource::<ItemGpu>()));
        uploaded
    }
}

/// Everything preparation leaves for the draw commands, in comparable form.
fn prepared(gpu: &ItemGpu) -> impl PartialEq + std::fmt::Debug + use<> {
    let draws: Vec<_> = gpu
        .draws
        .iter()
        .map(|draw| {
            let bounds = draw.bounds.map(|bounds| format!("{bounds:?}"));
            (draw.vertices.clone(), draw.instance, draw.cull_back, bounds)
        })
        .collect();
    (
        draws,
        bytemuck::cast_slice::<GpuItemInstance, u8>(&gpu.instance_scratch).to_vec(),
        (gpu.dynamic_count, gpu.dynamic_draws.clone()),
        gpu.environment_bits,
        gpu.mesh_buffer.as_ref().map(|buffer| buffer.id()),
        gpu._atlas.as_ref().map(|atlas| atlas.id()),
        gpu.glint.as_ref().map(|glint| glint._texture.id()),
    )
}

#[test]
fn settled_items_upload_once_and_every_change_reaches_its_own_frame() {
    let mut client = Client::new();
    let mut frame = frame();
    assert!(client.run(&frame));
    let settle = |client: &mut Client, frame: &mut Frame| {
        for _ in 0..2 {
            assert!(!client.run(frame), "a settled frame uploads nothing");
            if !frame.instances.iter().any(|instance| instance.glint) {
                frame.scroll[0] += 0.125;
            }
        }
    };
    settle(&mut client, &mut frame);

    let vertex = |x| ItemMeshVertex {
        position: [x, 0.0, 0.0],
        uv: [0.0; 2],
        normal: [0.0, 1.0, 0.0],
        layer: 0,
        color: render_model::OPAQUE_WHITE,
        glint_scale: [0.0; 2],
    };
    let run = |end, block| DynamicLightRun { end, block, sky: 0 };
    let changes: [Change; 22] = [
        ("block light", &|f| f.instances[1].block_level = 9),
        ("sky light", &|f| f.instances[2].sky_level = 0),
        ("pose", &|f| f.instances[0].world_from_item[1][3] += 1.0),
        ("remainder", &|f| {
            f.instances[0].position_remainder[0] = 0.004
        }),
        ("mirrored pose", &|f| {
            f.instances[0].world_from_item[0][0] *= -1.0;
        }),
        ("overlay", &|f| f.instances[2].overlay_rgba8 = 0xff00_00ff),
        ("model", &|f| f.instances[0].model = 1),
        ("order", &|f| f.instances.swap(0, 2)),
        ("added copy", &|f| f.instances.push(instance(1, 3.0))),
        ("hidden copy", &|f| {
            f.instances.remove(1);
        }),
        ("artwork", &|f| {
            f.revision += 1;
            f.models = Arc::from([sprite(4, &[0, 6, 9]), sprite(2, &[])]);
        }),
        ("daylight", &|f| f.daylight = 0.5),
        ("glint start", &|f| f.instances[1].glint = true),
        ("glint scroll", &|f| f.scroll[1] += 0.25),
        ("glint raster", &|f| f.glint = Some(raster(91))),
        ("glint end", &|f| f.instances[1].glint = false),
        ("lines", &|f| {
            f.dynamic = vec![vertex(0.0); 6];
            f.dynamic_light = vec![run(3, 4), run(6, 5)];
        }),
        ("line pose", &|f| f.dynamic[4] = vertex(1.0)),
        ("line light", &|f| f.dynamic_light[1] = run(6, 6)),
        ("line end", &|f| {
            f.dynamic.clear();
            f.dynamic_light.clear();
        }),
        ("last copy but one", &|f| f.instances.truncate(1)),
        ("replacement", &|f| f.instances[0] = instance(1, 9.0)),
    ];
    for (name, change) in changes {
        let ranges = |client: &Client| {
            let gpu = client.render.resource::<ItemGpu>();
            gpu.draws[0].vertices.clone()
        };
        let before = ranges(&client);
        change(&mut frame);
        assert!(client.run(&frame), "{name} must upload on its own frame");
        if name == "artwork" {
            assert_ne!(ranges(&client), before, "new meshes move the model ranges");
        }
        settle(&mut client, &mut frame);
    }

    let shown = frame.clone();
    frame.instances.clear();
    assert!(!client.run(&frame));
    assert!(client.render.resource::<ItemGpu>().draws.is_empty());
    assert!(
        client.run(&shown),
        "copies return on the frame they reappear"
    );
    assert!(!client.run(&shown));
}

#[test]
fn terrain_visibility_reaches_draws_while_the_scene_is_settled() {
    let mut client = Client::new();
    let mut frame = frame();
    let key = world::SubChunkKey::new(0, 0, 0, 0);
    frame.terrain.push(TerrainItemInstance {
        instance: instance(1, 5.0),
        visible: false,
        transitions: Arc::from([TerrainItemTransition {
            key,
            generation: 2,
            visible: true,
        }]),
    });
    client.run(&frame);
    client.run(&frame);
    client
        .render
        .run_system_once(terrain_items::begin_frame)
        .unwrap();
    client
        .render
        .resource_mut::<TerrainItemMeshGenerations>()
        .record(key, 2);
    client.prepare();
    let gpu = client.render.resource::<ItemGpu>();
    assert_eq!(gpu.draws.len(), frame.instances.len() + 1);
}

#[test]
fn a_settled_scene_is_prepared_again_after_a_failed_upload_or_a_new_device() {
    let mut client = Client::new();
    let frame = frame();
    client.run(&frame);
    client.run(&frame);
    {
        let mut gpu = client.render.resource_mut::<ItemGpu>();
        gpu.upload.record(false, None);
        gpu.ranges.clear();
        gpu.atlas_view = None;
        gpu.prepared = false;
    }
    client.prepare();
    assert!(client.render.resource::<ItemGpu>().draws.is_empty());
    let retried = (0..10_000).any(|_| {
        client.prepare();
        !client.render.resource::<ItemGpu>().draws.is_empty()
    });
    assert!(retried, "an unchanged scene must still retry its upload");
    assert!(!client.run(&frame));

    client.render.run_system_once(init_gpu).unwrap();
    assert!(client.run(&frame), "new buffers must be filled");
    assert!(!client.run(&frame));
}

#[test]
fn disjoint_models_batch_without_reordering_coplanar_copies() {
    let mut client = Client::new();
    let mut frame = frame();
    client.run(&frame);
    let runs = |client: &Client| {
        let gpu = client.render.resource::<ItemGpu>();
        let mut runs = Vec::new();
        for_each_instanced_run(&gpu.draws, None, |vertices, copies, _| {
            runs.push((vertices, copies));
        });
        runs
    };
    let gpu = client.render.resource::<ItemGpu>();
    let first = gpu.ranges[0].vertices.clone();
    let second = gpu.ranges[1].vertices.clone();
    assert_eq!(
        runs(&client),
        [(first.clone(), 0..2), (second.clone(), 2..3)]
    );
    assert_eq!(
        gpu.instance_scratch[1].rows,
        frame.instances[2].world_from_item
    );
    for item in &mut frame.instances {
        item.world_from_item = instance(0, 0.0).world_from_item;
    }
    client.run(&frame);
    assert_eq!(
        runs(&client),
        [(first.clone(), 0..1), (second, 1..2), (first, 2..3)]
    );
}

#[test]
fn model_replacement_eviction_and_growth_write_only_new_slots() {
    use std::{cell::RefCell, rc::Rc};
    let mut world = item_world();
    let writes = Rc::new(RefCell::new(Vec::new()));
    let _record = crate::gpu_allocation::inject({
        let writes = writes.clone();
        move |label, bytes| {
            if matches!(
                label,
                "dropped item texture layers upload" | "dropped item mesh upload"
            ) {
                writes.borrow_mut().push((label.to_owned(), bytes));
            }
            false
        }
    });
    let mut publish = |revision, models: Vec<DroppedItemModel>| {
        writes.borrow_mut().clear();
        world.resource_mut::<DroppedItemScene>().publish(
            revision,
            models.into(),
            &[],
            &[],
            &[],
            1.,
        );
        world.run_system_once(prepare_items).unwrap();
        let gpu = world.resource::<ItemGpu>();
        assert!(!gpu.upload.failed());
        let resident = &gpu.ranges[1];
        let atlas = gpu._atlas.as_ref().unwrap();
        (
            resident.layers.clone(),
            resident.vertices.clone(),
            atlas.id(),
            gpu.mesh_buffer.as_ref().unwrap().id(),
        )
    };
    let resident = sprite(8, &[1]);
    let original = publish(1, vec![sprite(1, &[]), resident.clone()]);
    assert_eq!(
        publish(2, vec![DroppedItemModel::Vacant, resident.clone()]),
        original
    );
    assert!(writes.borrow().is_empty());
    assert_eq!(
        publish(3, vec![sprite(1, &[0]), resident.clone()]),
        original
    );
    let count = |kind: &str| {
        writes
            .borrow()
            .iter()
            .filter(|(label, _)| label == kind)
            .count()
    };
    assert_eq!(count("dropped item mesh upload"), 1);
    assert_eq!(count("dropped item texture layers upload"), 1);
    let grown = publish(4, vec![sprite(1, &[0]), resident.clone(), sprite(128, &[])]);
    assert_eq!((&grown.0, &grown.1), (&original.0, &original.1));
    assert_ne!(grown.2, original.2);
    assert_ne!(grown.3, original.3);
    assert_eq!(count("dropped item mesh upload"), 1);
    assert_eq!(count("dropped item texture layers upload"), 1);
    assert_eq!(
        publish(5, vec![sprite(1, &[0]), resident.clone(), sprite(128, &[])]),
        grown
    );
    assert!(writes.borrow().is_empty());
    assert_eq!(publish(6, vec![sprite(1, &[0]), resident]), grown);
    assert!(writes.borrow().is_empty());
}

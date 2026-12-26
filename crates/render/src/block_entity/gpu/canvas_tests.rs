use std::collections::BTreeMap;

use super::*;
use crate::actor::gpu::ArtworkRawViews;
use crate::gpu_snapshot;
use render_model::{
    AtlasRect, BlockEntityScene, BlockEntitySubmission, Facing, MAP_CELL, MIN_DYNAMIC_ATLAS_WIDTH,
    SceneClock, SignFace, SignModel, SignMount, TEXT_CELL, TEXT_SLOT_COUNT,
};

/// Original static artwork filled with one shade.
fn artwork(width: u32, height: u32, shade: u8) -> assets::RuntimeBlockEntityAssets {
    let bytes = assets::encode_block_entity_catalog(
        b"{}",
        width,
        height,
        &vec![shade; (width * height * 4) as usize],
        &[],
    )
    .unwrap();
    assets::RuntimeBlockEntityAssets::decode(&bytes).unwrap()
}

/// A canvas whose every texel depends on `key` and its position.
fn canvas([width, height]: [u32; 2], key: u64) -> Vec<u8> {
    (0..height)
        .flat_map(|y| (0..width).map(move |x| (x, y)))
        .flat_map(|(x, y)| [!key as u8, x as u8, y as u8, 128 | (key >> 8) as u8])
        .collect()
}

fn render_world(device: wgpu::Device, queue: wgpu::Queue) -> World {
    let mut world = World::new();
    world.insert_resource(RenderDevice::from(device));
    world.insert_resource(RenderQueue::new(queue));
    world.init_resource::<render_scene::BlockEntityFrameResource>();
    world.init_resource::<render_scene::BlockSelectionFrameResource>();
    bevy::ecs::system::RunSystemOnce::run_system_once(&mut world, init_gpu).unwrap();
    world
}

/// The upload system on a real device beside a plain record of every canvas the scene painted.
struct Fixture {
    gpu: gpu_snapshot::Gpu,
    world: World,
    upload: Box<dyn System<In = (), Out = ()>>,
    scene: BlockEntityScene,
    /// The last canvas painted at each atlas position below the static rows.
    painted: BTreeMap<[u32; 2], ([u32; 2], Vec<u8>)>,
    repaints_of_used_cells: usize,
}

impl Fixture {
    fn new() -> Option<Self> {
        let gpu = gpu_snapshot::Gpu::for_fixture("changed sign and map canvases")?;
        eprintln!("canvas upload snapshot backend: {:?}", gpu.backend);
        let mut world = render_world(gpu.device.clone(), gpu.queue.clone());
        world.init_resource::<ArtworkRawViews>();
        let mut upload = Box::new(IntoSystem::into_system(prepare_resources));
        upload.initialize(&mut world);
        let mut scene = BlockEntityScene::default();
        scene.install_assets(&artwork(MIN_DYNAMIC_ATLAS_WIDTH, 64, 90));
        Some(Self {
            gpu,
            world,
            upload,
            scene,
            painted: BTreeMap::new(),
            repaints_of_used_cells: 0,
        })
    }

    fn record(&mut self, rect: Option<AtlasRect>, painted: Option<Vec<u8>>) {
        let (Some(rect), Some(pixels)) = (rect, painted) else {
            return;
        };
        let static_height = self.scene.atlas().unwrap().static_height();
        let origin = [rect.x as u32, rect.y as u32 - static_height];
        let size = [rect.width as u32, rect.height as u32];
        if self.painted.insert(origin, (size, pixels)).is_some() {
            self.repaints_of_used_cells += 1;
        }
    }

    fn sign(&mut self, key: u64) {
        let mut painted = None;
        let rect = self
            .scene
            .text_rect(key, || painted.insert(canvas(TEXT_CELL, key)).clone());
        self.record(rect, painted);
    }

    fn map(&mut self, key: u64) {
        let mut painted = None;
        let rect = self
            .scene
            .map_rect(key, || painted.insert(canvas(MAP_CELL, key)).clone());
        self.record(rect, painted);
    }

    /// Keeps enough signs in use, without drawing, to put two on a second page.
    fn fill_signs(&mut self, first_key: u64) {
        for _ in 0..8 {
            for key in first_key..first_key + TEXT_SLOT_COUNT as u64 + 2 {
                self.sign(key);
            }
            self.update();
        }
    }

    /// Keeps enough maps in use, without drawing, to put two on a second page.
    fn fill_maps(&mut self, first_key: u64) {
        for _ in 0..2 {
            for key in first_key..first_key + 18 {
                self.map(key);
            }
            self.update();
        }
    }

    /// Ends the scene's frame without the renderer seeing it.
    fn update(&mut self) {
        self.scene.update(SceneClock::default(), &[], &[]);
    }

    fn draw(&mut self) {
        self.update();
        self.world
            .insert_resource(render_scene::BlockEntityFrameResource(
                self.scene.frame().clone(),
            ));
        self.upload.run((), &mut self.world).unwrap();
    }

    /// The complete atlas, composed without the renderer.
    fn expected(&self) -> ([u32; 2], Vec<u8>) {
        let atlas = self.scene.atlas().unwrap();
        let size = atlas.size();
        let stride = size[0] as usize * 4;
        let mut pixels = atlas.static_rgba8().to_vec();
        pixels.resize(stride * size[1] as usize, 0);
        for ([x, y], ([width, _], canvas)) in &self.painted {
            let line = *width as usize * 4;
            for (row, source) in canvas.chunks_exact(line).enumerate() {
                let start =
                    (atlas.static_height() + y) as usize * stride + row * stride + *x as usize * 4;
                pixels[start..start + line].copy_from_slice(source);
            }
        }
        (size, pixels)
    }

    /// Compares every texel of the uploaded atlas with `expected` on the device.
    fn matches(&self, size: [u32; 2], expected: &[u8]) -> bool {
        let reference = self.gpu.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("expected atlas"),
            size: wgpu::Extent3d {
                width: size[0],
                height: size[1],
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8UnormSrgb,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            texture_binding_view_dimension: None,
            view_formats: &[],
        });
        self.gpu.queue.write_texture(
            reference.as_image_copy(),
            expected,
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(size[0] * 4),
                rows_per_image: None,
            },
            reference.size(),
        );
        let shader = format!(
            r#"
@group(0) @binding(0) var atlas: texture_2d<f32>;
@group(0) @binding(1) var expected: texture_2d<f32>;
@vertex fn vertex(@builtin(vertex_index) index: u32) -> @builtin(position) vec4<f32> {{
    let corners = array(vec2(-1.0, -1.0), vec2(3.0, -1.0), vec2(-1.0, 3.0));
    return vec4(corners[index], 0.5, 1.0);
}}
@fragment fn fragment(@builtin(position) position: vec4<f32>) -> @location(0) vec4<f32> {{
    let size = textureDimensions(expected);
    var same = all(size == textureDimensions(atlas));
    let block = (size + {side}u - 1u) / {side}u;
    let first = vec2<u32>(position.xy) * block;
    let end = min(first + block, size);
    for (var y = first.y; y < end.y; y++) {{
        for (var x = first.x; x < end.x; x++) {{
            let texel = vec2(x, y);
            same = same && all(textureLoad(atlas, texel, 0) == textureLoad(expected, texel, 0));
        }}
    }}
    return select(vec4(1.0, 0.0, 0.0, 1.0), vec4(0.0, 1.0, 0.0, 1.0), same);
}}
"#,
            side = gpu_snapshot::SNAPSHOT_SIDE
        );
        let view = self.world.resource::<BlockEntityGpu>().view.as_ref();
        self.gpu
            .render_srgb(
                &shader,
                "vertex",
                &[gpu_snapshot::Draw {
                    fragment: "fragment",
                    vertices: 0..3,
                    bindings: &[
                        wgpu::BindGroupEntry {
                            binding: 0,
                            resource: wgpu::BindingResource::TextureView(view.unwrap()),
                        },
                        wgpu::BindGroupEntry {
                            binding: 1,
                            resource: wgpu::BindingResource::TextureView(
                                &reference.create_view(&Default::default()),
                            ),
                        },
                    ],
                    blend: None,
                    write_depth: false,
                }],
            )
            .as_chunks::<4>()
            .0
            .iter()
            .all(|pixel| *pixel == [0, 255, 0, 255])
    }

    fn assert_shown(&self, case: &str) {
        let (size, expected) = self.expected();
        assert!(self.matches(size, &expected), "{case}");
    }
}

#[test]
fn the_atlas_shows_every_painted_canvas_after_each_kind_of_change() {
    let Some(mut fixture) = Fixture::new() else {
        return;
    };
    fixture.draw();
    fixture.assert_shown("no canvases");
    fixture.sign(0);
    fixture.map(0);
    fixture.draw();
    fixture.assert_shown("first sign and map");
    let (size, mut wrong) = fixture.expected();
    let last_sign_texel = wrong.iter().rposition(|value| *value != 0).unwrap();
    wrong[last_sign_texel] ^= 1;
    assert!(
        !fixture.matches(size, &wrong),
        "the comparison sees one wrong texel"
    );

    fixture.sign(1);
    fixture.draw();
    fixture.assert_shown("one edited sign");
    fixture.map(1);
    fixture.draw();
    fixture.assert_shown("one new map revision");
    for key in 2..18 {
        fixture.sign(key);
        fixture.map(key);
    }
    fixture.draw();
    fixture.assert_shown("a full frame of new canvases");

    for key in 20..68 {
        fixture.sign(key);
        if key % 16 == 3 {
            fixture.update();
        }
    }
    fixture.draw();
    fixture.assert_shown("several scene frames between two uploads");

    for raw_views in [true, false] {
        fixture.world.insert_resource(ArtworkRawViews(raw_views));
        fixture.draw();
        fixture.assert_shown("a texture recreated for raw views");
        fixture.sign(100 + u64::from(raw_views));
        fixture.draw();
        fixture.assert_shown("one edited sign on a recreated texture");
    }

    let before = fixture.repaints_of_used_cells;
    for key in 200..260 {
        fixture.sign(key);
        fixture.map(key);
        fixture.draw();
        if key % 10 == 0 {
            fixture.assert_shown("reused cells");
        }
    }
    assert!(fixture.repaints_of_used_cells > before + 60);
    fixture.assert_shown("reused cells");

    let height = fixture.scene.atlas().unwrap().size()[1];
    for _ in 0..8 {
        for key in 300..=300 + TEXT_SLOT_COUNT as u64 {
            fixture.sign(key);
        }
        for key in 300..324 {
            fixture.map(key);
        }
        fixture.draw();
        fixture.assert_shown("growing sign and map pages");
    }
    let grown = fixture.scene.atlas().unwrap().size()[1];
    assert!(grown > height);

    for (width, height, shade) in [
        (MIN_DYNAMIC_ATLAS_WIDTH, 64, 10),
        (MIN_DYNAMIC_ATLAS_WIDTH, 256, 20),
        (MIN_DYNAMIC_ATLAS_WIDTH * 2, 128, 30),
        (MIN_DYNAMIC_ATLAS_WIDTH, 64, 40),
    ] {
        assert!(fixture.scene.reload_assets(&artwork(width, height, shade)));
        fixture.draw();
        fixture.assert_shown("a reloaded pack");
        fixture.sign(400 + u64::from(shade));
        fixture.map(400 + u64::from(shade));
        fixture.draw();
        fixture.assert_shown("one edited sign after a pack reload");
    }

    // The second session starts with the same static pixels and atlas size as the first one.
    for session in 0..2 {
        fixture
            .scene
            .install_assets(&artwork(MIN_DYNAMIC_ATLAS_WIDTH, 64, 40));
        fixture.painted.clear();
        fixture.map(500 + session);
        fixture.draw();
        fixture.assert_shown("a new session");
        for key in 510..514 {
            fixture.sign(key + session * 10);
            fixture.map(key + session * 10);
        }
        fixture.draw();
        fixture.assert_shown("the first signs of a session");
    }
}

/// Two sessions with equal artwork and atlas size place sign and map pages at the same rows when
/// their pools grew in a different order.
#[test]
fn a_session_with_swapped_sign_and_map_pages_replaces_every_old_texel() {
    let Some(mut fixture) = Fixture::new() else {
        return;
    };
    fixture.fill_maps(0);
    fixture.fill_signs(0);
    fixture.draw();
    fixture.assert_shown("the map page grew first");
    let size = fixture.scene.atlas().unwrap().size();

    fixture
        .scene
        .install_assets(&artwork(MIN_DYNAMIC_ATLAS_WIDTH, 64, 90));
    fixture.painted.clear();
    fixture.fill_signs(1_000);
    fixture.fill_maps(1_000);
    fixture.draw();
    assert_eq!(fixture.scene.atlas().unwrap().size(), size);
    fixture.assert_shown("the sign page grew first");
}

#[test]
fn canvases_painted_while_the_atlas_has_no_texture_appear_once_it_returns() {
    let Some(mut fixture) = Fixture::new() else {
        return;
    };
    for key in 0..4 {
        fixture.sign(key);
    }
    fixture.draw();
    fixture.world.insert_resource(ArtworkRawViews(true));
    {
        let _failure = crate::gpu_allocation::inject(|label, _| label == "block-entity atlas");
        fixture.draw();
        assert!(fixture.world.resource::<BlockEntityGpu>().texture.is_none());
        fixture.sign(4);
        fixture.draw();
    }
    for _ in 0..=crate::gpu_allocation::MIN_RETRY_FRAMES {
        fixture.draw();
    }
    fixture.assert_shown("a retried atlas");
}

/// A scene showing a street of signs, with the device-free upload system behind it.
struct Street {
    world: World,
    upload: Box<dyn System<In = (), Out = ()>>,
    scene: BlockEntityScene,
    signs: Vec<BlockEntitySubmission>,
}

impl Street {
    const SIGNS: u64 = 60;
    const MAPS: u64 = 12;

    fn new() -> Self {
        let (device, queue) = wgpu::Device::noop(&Default::default());
        let mut world = render_world(device, queue);
        let mut upload = Box::new(IntoSystem::into_system(prepare_resources));
        upload.initialize(&mut world);
        let mut scene = BlockEntityScene::default();
        scene.install_assets(&artwork(MIN_DYNAMIC_ATLAS_WIDTH, 64, 90));
        let mut street = Self {
            world,
            upload,
            scene,
            signs: Vec::new(),
        };
        for _ in 0..6 {
            street.signs = (0..Self::SIGNS)
                .filter_map(|key| {
                    let rect = street.scene.text_rect(key, || canvas(TEXT_CELL, key))?;
                    Some(Self::sign(key as i32, rect))
                })
                .collect();
            for key in 0..Self::MAPS {
                street.scene.map_rect(key, || canvas(MAP_CELL, key));
            }
            street.draw();
        }
        assert_eq!(street.signs.len() as u64, Self::SIGNS);
        street
    }

    fn sign(index: i32, rect: AtlasRect) -> BlockEntitySubmission {
        BlockEntitySubmission {
            block: [index % 20, 64, index / 20],
            light: 1.0.into(),
            kind: render_model::BlockEntityKind::Sign(SignModel {
                mount: SignMount::Wall(Facing::North),
                front: Some(SignFace {
                    rect,
                    glowing: false,
                }),
                back: None,
            }),
        }
    }

    fn draw(&mut self) {
        let frame = self
            .scene
            .update(SceneClock::default(), &[], &self.signs)
            .clone();
        self.world
            .insert_resource(render_scene::BlockEntityFrameResource(frame));
        self.upload.run((), &mut self.world).unwrap();
        self.world.resource::<RenderQueue>().submit([]);
    }

    #[inline(never)]
    fn street_edits_one_sign(&mut self, key: u64, pixels: Vec<u8>) {
        let rect = self.scene.text_rect(key, || pixels).unwrap();
        self.signs[0] = Self::sign(0, rect);
        self.draw();
    }

    #[inline(never)]
    fn street_repaints_one_map(&mut self, key: u64, pixels: Vec<u8>) {
        self.scene.map_rect(key, || pixels).unwrap();
        self.draw();
    }

    #[inline(never)]
    fn street_streams_in_signs(&mut self, first_key: u64, pixels: Vec<Vec<u8>>) {
        for (slot, (key, pixels)) in (first_key..).zip(pixels).enumerate() {
            let rect = self.scene.text_rect(key, || pixels).unwrap();
            self.signs[slot] = Self::sign(slot as i32, rect);
        }
        self.draw();
    }
}

#[test]
fn a_changed_canvas_costs_its_own_pixels_instead_of_the_whole_strip() {
    const FRAMES: u64 = 20;
    const STREAMED: usize = 16;
    let mut street = Street::new();
    let size = street.scene.atlas().unwrap().size();
    let mut edited = Vec::new();
    let mut repainted = Vec::new();
    let mut streamed = Vec::new();
    for frame in 0..FRAMES {
        let sign = canvas(TEXT_CELL, frame);
        let map = canvas(MAP_CELL, frame);
        let burst = vec![canvas(TEXT_CELL, frame); STREAMED];
        let measure = |work: &mut dyn FnMut()| test_alloc::measure(work).1.bytes;
        let mut sign = Some(sign);
        edited.push(measure(&mut || {
            street.street_edits_one_sign(1_000 + frame, sign.take().unwrap());
        }));
        let mut map = Some(map);
        repainted.push(measure(&mut || {
            street.street_repaints_one_map(1_000 + frame, map.take().unwrap());
        }));
        let mut burst = Some(burst);
        streamed.push(measure(&mut || {
            street.street_streams_in_signs(2_000 + frame * 100, burst.take().unwrap());
        }));
    }
    assert_eq!(street.scene.atlas().unwrap().size(), size);
    let mean = |bytes: &[usize]| bytes.iter().sum::<usize>() / bytes.len();
    eprintln!(
        "allocated bytes per frame: one sign {}, one map {}, {STREAMED} signs {}",
        mean(&edited),
        mean(&repainted),
        mean(&streamed)
    );
    let bytes = |[width, height]: [u32; 2]| (width * height * 4) as usize;
    let bookkeeping = 64 * 1024;
    for (name, allocated, painted) in [
        ("one sign", edited, bytes(TEXT_CELL)),
        ("one map", repainted, bytes(MAP_CELL)),
        ("streamed signs", streamed, bytes(TEXT_CELL) * STREAMED),
    ] {
        let limit = painted * 3 + bookkeeping;
        assert!(
            allocated.iter().all(|bytes| *bytes < limit),
            "{name}: {allocated:?} bytes, over {limit}"
        );
    }
}

#[test]
fn growth_uploads_only_the_new_page_and_preserves_prior_demand() {
    let mut street = Street::new();
    for _ in 0..4 {
        for key in 0..TEXT_SLOT_COUNT as u64 {
            street.scene.text_rect(key, || canvas(TEXT_CELL, key));
        }
        for key in 0..16 {
            street.scene.map_rect(key, || canvas(MAP_CELL, key));
        }
        street.draw();
    }
    let first = street.scene.atlas().unwrap().size();
    let _guard = crate::gpu_allocation::inject(|label, _| {
        assert_ne!(
            label, "block-entity atlas upload",
            "static rows already resident"
        );
        false
    });
    // The first miss in a reordered scan must leave all prior visible keys resident.
    street
        .scene
        .map_rect(1000, || canvas(MAP_CELL, 1000))
        .unwrap();
    for key in 0..16 {
        street
            .scene
            .map_rect(key, || panic!("visible map evicted"))
            .unwrap();
    }
    for key in 0..TEXT_SLOT_COUNT as u64 {
        street
            .scene
            .text_rect(key, || panic!("visible sign evicted"))
            .unwrap();
    }
    street.draw();
    let writes = &street.world.resource::<BlockEntityGpu>().canvases.writes;
    assert_eq!(writes.len(), 1);
    assert_eq!(writes[0].1, MAP_CELL);
    let second = street.scene.atlas().unwrap().size();
    assert!(second[1] > first[1]);

    street
        .scene
        .text_rect(1000, || canvas(TEXT_CELL, 1000))
        .unwrap();
    for key in 0..TEXT_SLOT_COUNT as u64 {
        street
            .scene
            .text_rect(key, || panic!("visible sign evicted"))
            .unwrap();
    }
    street.draw();
    let writes = &street.world.resource::<BlockEntityGpu>().canvases.writes;
    assert_eq!(writes.len(), 1);
    assert_eq!(writes[0].1, TEXT_CELL);
    assert!(street.scene.atlas().unwrap().size()[1] > second[1]);
}

#[test]
fn retained_sign_rects_stay_pinned_without_repeating_key_lookups() {
    let mut street = Street::new();
    for scan in 0..6 {
        for slot in 0..16 {
            let key = 1000 + scan * 16 + slot;
            street
                .scene
                .text_rect(key, || canvas(TEXT_CELL, key))
                .unwrap();
        }
        street.draw();
    }
    for key in 0..Street::SIGNS {
        street
            .scene
            .text_rect(key, || panic!("visible sign evicted"))
            .unwrap();
    }
}

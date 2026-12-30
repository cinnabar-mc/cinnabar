use super::{SceneTarget, reuse, tests::view_fixture};
use bevy::{
    anti_alias::smaa::Smaa,
    camera::CameraMainTextureUsages,
    ecs::schedule::SingleThreadedExecutor,
    prelude::*,
    render::{
        camera::ExtractedCamera,
        render_resource::{TextureFormat, TextureUsages},
        renderer::{RenderContext, RenderDevice},
        texture::TextureCache,
        view::ViewTarget,
    },
};
use render_scene::CameraMotionBlur;
use wgpu::DownlevelFlags;

/// A single-sample camera whose scene colour is prepared once per [`Self::frame`].
struct Fixture {
    world: World,
    view: Entity,
    schedule: Schedule,
}

impl Fixture {
    /// Runs the first frame with `usages` on the noop adapter, which supports view formats, or
    /// without an adapter.
    fn new(usages: TextureUsages, adapter: bool) -> Self {
        let (mut world, view, mut schedule, noop) = view_fixture();
        // Allocation failures are injected per thread.
        schedule.set_executor(SingleThreadedExecutor::new());
        if adapter {
            world.insert_resource(noop);
        }
        world
            .entity_mut(view)
            .insert((CameraMainTextureUsages(usages), Msaa::Off));
        let mut fixture = Self {
            world,
            view,
            schedule,
        };
        fixture.frame();
        fixture
    }

    /// The usages `admit_copy_destination` leaves on a 3D camera.
    fn reusing() -> Self {
        Self::new(copyable(), true)
    }

    fn frame(&mut self) {
        self.world.resource_mut::<TextureCache>().update();
        self.schedule.run(&mut self.world);
    }

    fn scene(&self) -> &SceneTarget {
        self.world.get(self.view).unwrap()
    }

    fn target(&self) -> &ViewTarget {
        self.world.get(self.view).unwrap()
    }

    /// Whether scene colour is a texture of its own rather than either main texture.
    fn separate(&self) -> bool {
        let scene = self.scene().texture.id();
        scene != self.target().main_texture().id()
            && scene != self.target().main_texture_other().id()
    }

    /// How many command buffers `draw` records; a skipped copy opens no encoder.
    fn recorded(
        &mut self,
        draw: impl FnOnce(&World, &mut RenderContext, &SceneTarget, &ViewTarget),
    ) -> usize {
        let device = self.world.resource::<RenderDevice>().clone();
        let view = self.view;
        crate::render_test_support::record(&mut self.world, &device, |world, context| {
            draw(
                world,
                context,
                world.get(view).unwrap(),
                world.get(view).unwrap(),
            );
        })
        .1
        .len()
    }
}

fn copyable() -> TextureUsages {
    CameraMainTextureUsages::default().0 | TextureUsages::COPY_DST
}

/// Finishing an in-place frame is final even if another pass swaps the main texture.
/// Resuming the scene re-enables exactly one copy to the new destination.
#[test]
fn in_place_finish_stays_latched_until_the_scene_resumes() {
    use bevy::{ecs::system::RunSystemOnce, render::renderer::CurrentView};
    let mut fixture = Fixture::reusing();
    fixture.world.insert_resource(CurrentView(fixture.view));
    let needs_finish =
        |world: &mut World| world.run_system_once(super::nodes::needs_finish).unwrap();
    let finish =
        |world: &World, context: &mut RenderContext, scene: &SceneTarget, target: &ViewTarget| {
            scene.finish_lazily(context, world, target, false);
            scene.ensure_resolved(context, world, target);
        };
    assert!(needs_finish(&mut fixture.world));
    assert_eq!(fixture.recorded(finish), 0);
    assert!(!needs_finish(&mut fixture.world));
    fixture.target().post_process_write();
    assert_eq!(fixture.recorded(finish), 0);
    fixture.scene().resume();
    assert!(needs_finish(&mut fixture.world));
    assert_eq!(fixture.recorded(finish), 1);
    assert!(!needs_finish(&mut fixture.world));
    assert_eq!(fixture.recorded(finish), 0);
    fixture.frame();
    assert!(needs_finish(&mut fixture.world));
    assert_eq!(fixture.recorded(finish), 0);
}

/// The scene draws into the main texture through linear and encoded views, allocates nothing
/// and copies nothing at either boundary.
#[test]
fn single_sample_scene_is_the_main_texture_and_skips_both_copies() {
    let failure = crate::gpu_allocation::inject(|label, _| label == "shared main-pass colour");
    let mut fixture = Fixture::reusing();
    drop(failure);
    let (scene, target) = (fixture.scene(), fixture.target());
    assert!(scene.is_main_texture(target));
    assert_eq!(scene.format(), TextureFormat::Rgba8UnormSrgb);
    assert_eq!(
        scene.color_view(false).id(),
        target.main_texture_view().id()
    );
    assert_ne!(scene.color_view(true).id(), scene.color_view(false).id());

    assert_eq!(
        fixture.recorded(|_, context, scene, target| scene.copy_from_main(context, target)),
        0
    );
    assert_eq!(
        fixture.recorded(|world, context, scene, target| scene.finish(context, world, target)),
        0
    );
}

/// A post-process write mid-frame makes the other texture current: both boundaries copy again,
/// and the next frame's scene follows the current texture with views it already holds.
#[test]
fn a_swapped_main_texture_is_copied_to_and_then_followed_by_identity() {
    let mut fixture = Fixture::reusing();
    let first = fixture.scene().texture.id();
    let encoded = fixture.scene().color_view(true).id();

    fixture.target().post_process_write();
    assert!(!fixture.scene().is_main_texture(fixture.target()));
    assert_eq!(
        fixture.recorded(|_, context, scene, target| scene.copy_from_main(context, target)),
        1
    );
    assert_eq!(
        fixture.recorded(|world, context, scene, target| scene.finish(context, world, target)),
        1
    );

    fixture.frame();
    assert_ne!(fixture.scene().texture.id(), first);
    assert_ne!(fixture.scene().color_view(true).id(), encoded);
    assert!(fixture.scene().is_main_texture(fixture.target()));

    fixture.target().post_process_write();
    fixture.frame();
    assert_eq!(fixture.scene().texture.id(), first);
    assert_eq!(fixture.scene().color_view(true).id(), encoded);
    assert!(fixture.scene().is_main_texture(fixture.target()));
}

/// A resize, or a same-size reallocation, never leaves the scene on a texture Bevy dropped.
#[test]
fn reallocated_main_textures_replace_the_retained_views() {
    let mut fixture = Fixture::reusing();
    let first = fixture.scene().texture.id();
    fixture
        .world
        .get_mut::<ExtractedCamera>(fixture.view)
        .unwrap()
        .physical_target_size = Some(UVec2::new(8, 4));
    fixture.frame();
    let resized = fixture.scene().texture.id();
    assert_ne!(resized, first);
    assert_eq!(fixture.scene().texture.width(), 8);
    assert!(fixture.scene().is_main_texture(fixture.target()));

    fixture.world.insert_resource(TextureCache::default());
    fixture.frame();
    assert_ne!(fixture.scene().texture.id(), resized);
    assert!(fixture.scene().is_main_texture(fixture.target()));
}

/// WebGL2, worlds without an adapter, transient main textures and multisampled scenes keep
/// separate scene colour.
#[test]
fn unsupported_views_keep_separate_scene_colour() {
    let mut without_adapter = Fixture::new(copyable(), false);
    assert!(without_adapter.separate());
    assert_eq!(
        without_adapter
            .recorded(|world, context, scene, target| scene.finish(context, world, target)),
        1
    );
    let transient = TextureUsages::RENDER_ATTACHMENT | TextureUsages::TRANSIENT_ATTACHMENT;
    assert!(Fixture::new(transient, true).separate());

    let mut fixture = Fixture::reusing();
    let allowed = |flags| reuse::allowed(fixture.target(), flags, 1, (false, false));
    assert!(allowed(DownlevelFlags::all()));
    assert!(!allowed(
        DownlevelFlags::all().difference(DownlevelFlags::VIEW_FORMATS)
    ));

    fixture.world.entity_mut(fixture.view).insert(Msaa::Sample4);
    fixture.frame();
    assert!(fixture.separate());
    assert_eq!(fixture.scene().texture.sample_count(), 4);
}

/// SMAA and motion blur sample the main texture while drawing into the scene, so each needs two
/// textures.
#[test]
fn effects_that_read_the_main_texture_keep_a_distinct_scene_texture() {
    fn check<E: Component>(effect: E) {
        let mut fixture = Fixture::reusing();
        assert!(!fixture.separate());
        fixture.world.entity_mut(fixture.view).insert(effect);
        fixture.frame();
        assert!(fixture.separate());
        fixture.world.entity_mut(fixture.view).remove::<E>();
        fixture.frame();
        assert!(!fixture.separate());
    }
    check(Smaa::default());
    check(CameraMotionBlur {
        exposure_seconds: 1.0 / 60.0,
        samples: 17,
        reset_epoch: 1,
        delta_seconds: 1.0 / 60.0,
    });
}

//! Which terrain sections opaque fog hides from each camera.
//!
//! A fully fogged section still covers whatever lies behind it, so dropping it is invisible only
//! where the sky behind is the same flat fog colour and nothing drawn without fog stands farther
//! out than the culled sections start.

use bevy::{
    anti_alias::smaa::Smaa,
    camera::{Camera, visibility::VisibleEntities},
    ecs::system::SystemParam,
    math::{Vec2, Vec3},
    prelude::{Entity, GlobalTransform, Local, Query, Res, ResMut, Resource, With, Without},
    render::extract_resource::ExtractResource,
};
use meshing::{CLOUD_UNDERSIDE_Y, CameraMedium};
use render_api::render_state::{BlendState, CompareFunction};
use render_model::{ActorGpuInstance, ActorRigRenderFrame, NAMETAG_BLOCKS_PER_FONT_PIXEL};
use render_scene::{
    ActorRenderFrame, AimAssistHighlightScene, AtmosphereFrame, AtmosphereTextureAssets,
    BlockEntityFrameResource, BlockSelectionFrameResource, CameraMotionBlur, CloudVisibility,
    EnhancedRendering, EntityShadowScene, LightningScene, MediaScreenScene, ModRenderScene,
    NametagSceneResource, ParticleGpuFrame, PrimitiveShapesScene, SkyKind, SkyboxSettings,
    shaderpack::ShaderPackRendering,
};

use crate::chunk::gpu_cull::model::CullFog;

#[cfg(test)]
mod tests;

/// Blocks kept past opaque fog, beyond every rounding error of the fog shaders' distances.
const FOG_MARGIN: f32 = 1.0;
/// Smallest fog span the terrain shaders divide by.
const MIN_FOG_SPAN: f32 = 0.0001;
/// Overlay reach rounds up to this step, so drifting particles do not recull every frame.
const REACH_STEP: f32 = 16.0;
/// Model reach around an actor's origin at unit scale, past the largest vanilla mobs.
const ACTOR_EXTENT: f32 = 32.0;
/// Sine of a sun elevation, about 15.7 degrees, that keeps the whole sun sprite above the
/// horizon and is past the point where the moon stops drawing.
const HIGH_SUN_SINE: f32 = 0.27;
/// Rain level at which the sky shader has faded the sun and moon out.
const CELESTIAL_FREE_RAIN: f32 = 0.5;

/// Fog culls of this frame's cameras; a camera without one draws all its terrain.
#[derive(Resource, ExtractResource, Clone, Debug, Default, PartialEq)]
#[extract_app(bevy::render::RenderApp)]
pub(in crate::chunk) struct FogCulledViews(Vec<(Entity, CullFog)>);

impl FogCulledViews {
    /// The cull of main-world camera `view`.
    pub(in crate::chunk) fn of(&self, view: Entity) -> Option<CullFog> {
        self.0
            .iter()
            .find(|(entity, _)| *entity == view)
            .map(|&(_, fog)| fog)
    }
}

/// Content that shows through full fog, because it is drawn unfogged or adds to the scene.
/// Fully fogged terrain can still hide it, so terrain it could stand behind must stay.
#[derive(SystemParam)]
pub(super) struct UnfoggedScenes<'w, 's> {
    blocks: Option<Res<'w, BlockEntityFrameResource>>,
    /// Bounds of the block frame's unfogged vertices, for the revision they were read from.
    block_bounds: Local<'s, (Option<u64>, Option<[Vec3; 2]>)>,
    selection: Option<Res<'w, BlockSelectionFrameResource>>,
    aim: Option<Res<'w, AimAssistHighlightScene>>,
    particles: Option<Res<'w, ParticleGpuFrame>>,
    nametags: Option<Res<'w, NametagSceneResource>>,
    shadows: Option<Res<'w, EntityShadowScene>>,
    actors: Option<Res<'w, ActorRenderFrame>>,
    lightning: Option<Res<'w, LightningScene>>,
    media: Option<Res<'w, MediaScreenScene>>,
    mods: Option<Res<'w, ModRenderScene>>,
    shapes: Option<Res<'w, PrimitiveShapesScene>>,
}

impl UnfoggedScenes<'_, '_> {
    /// Reads the block frame's vertices again only when its geometry changed.
    fn refresh_blocks(&mut self) {
        let Some(frame) = self.blocks.as_deref() else {
            return;
        };
        if self.block_bounds.0 == Some(frame.revision) {
            return;
        }
        let bounds = frame
            .solid
            .iter()
            .chain(frame.overlay.iter())
            .filter(|vertex| !vertex.is_fogged())
            .chain(frame.crack.iter())
            .chain(frame.additive.iter())
            .map(|vertex| Vec3::from_array(vertex.position))
            .fold(None, |bounds: Option<[Vec3; 2]>, position| {
                let [low, high] = bounds.unwrap_or([position; 2]);
                Some([low.min(position), high.max(position)])
            });
        *self.block_bounds = (Some(frame.revision), bounds);
    }

    /// Whether content of unknown extent draws: bolts, screens, server shapes or mod drawing.
    fn unbounded(&self) -> bool {
        self.lightning
            .as_ref()
            .is_some_and(|scene| !scene.records.is_empty())
            || self
                .media
                .as_ref()
                .is_some_and(|scene| !scene.screens.is_empty())
            || self.mods.as_ref().is_some_and(|scene| {
                scene.pass_count() != 0
                    || scene.vertex_count() != 0
                    || !scene.retained.is_empty()
                    || !scene.masks.is_empty()
            })
            // A store busy uploading counts as drawn for this frame.
            || self.shapes.as_ref().is_some_and(|scene| {
                scene.store.try_lock().map_or(true, |store| !store.is_empty())
            })
    }

    /// Distance from `eye` that holds every unfogged draw, or `None` when nothing bounds them.
    fn reach(&mut self, eye: Vec3) -> Option<f32> {
        if self.unbounded() {
            return None;
        }
        self.refresh_blocks();
        let blocks = self
            .block_bounds
            .1
            .iter()
            .map(|[low, high]| (eye - *low).abs().max((*high - eye).abs()).length());
        let selection = self.selection.iter().flat_map(|frame| {
            frame
                .outline
                .iter()
                .chain(frame.highlight.iter())
                .map(move |vertex| Vec3::from_array(vertex.position).distance(eye))
        });
        let aim = self
            .aim
            .iter()
            .filter_map(|scene| scene.target)
            .map(|quad| quad.center.distance(eye) + quad.right.length() + quad.up.length());
        let particles = self.particles.iter().flat_map(|frame| {
            [&frame.opaque, &frame.blend, &frame.add]
                .into_iter()
                .flat_map(|list| list.iter())
                .map(move |particle| {
                    let axis = |axis: &[f32; 4]| Vec3::from_slice(&axis[..3]).length();
                    Vec3::from_slice(&particle.center_light[..3]).distance(eye)
                        + axis(&particle.axis_x)
                        + axis(&particle.axis_y)
                })
        });
        let nametags = self.nametags.iter().flat_map(|scene| {
            scene
                .records
                .iter()
                .filter(|record| record.depth_tested != 0)
                .map(move |record| {
                    let [x0, y0, x1, y1] = record.rect.map(f32::abs);
                    Vec3::from_array(record.anchor).distance(eye)
                        + Vec2::new(x0.max(x1), y0.max(y1)).length() * NAMETAG_BLOCKS_PER_FONT_PIXEL
                        + record.line_lift.abs()
                })
        });
        let shadows = self.shadows.iter().flat_map(|scene| {
            scene.0.shadows.iter().map(move |shadow| {
                let (low, high) = shadow.bounds();
                let (low, high) = (Vec3::from_array(low), Vec3::from_array(high));
                ((low + high) * 0.5).distance(eye) + low.distance(high) * 0.5
            })
        });
        let actors = self.actors.iter().flat_map(|frame| {
            frame
                .rig
                .instances
                .iter()
                .filter(move |instance| !fades_into_fog(&frame.rig, instance))
                .map(move |instance| {
                    let rows = instance.world_from_actor;
                    let origin = Vec3::from_array(rows.map(|row| row[3]));
                    let scale = (0..3)
                        .map(|axis| Vec3::from_array(rows.map(|row| row[axis])).length())
                        .fold(1.0, f32::max);
                    origin.distance(eye) + ACTOR_EXTENT * scale
                })
        });
        let farthest = blocks
            .chain(selection)
            .chain(aim)
            .chain(particles)
            .chain(nametags)
            .chain(shadows)
            .chain(actors)
            .fold(0.0, f32::max);
        Some((farthest / REACH_STEP).ceil() * REACH_STEP)
    }
}

/// Whether an actor past full fog leaves the fog colour behind it unchanged. Additive and other
/// special blends do not, nor does glint, which some materials add after fog.
fn fades_into_fog(rig: &ActorRigRenderFrame, instance: &ActorGpuInstance) -> bool {
    instance.glint[2] == 0.0
        && rig
            .rasters
            .get(instance.raster as usize)
            .is_some_and(|raster| {
                raster.write_color
                    && raster.blend.is_none_or(|blend| blend == BlendState::ALPHA)
                    && matches!(
                        raster.depth.compare,
                        Some(CompareFunction::Less | CompareFunction::LessEqual)
                    )
            })
}

/// What the sky pass and clouds draw behind terrain.
#[derive(SystemParam)]
pub(super) struct Backdrop<'w> {
    frame: Option<Res<'w, AtmosphereFrame>>,
    assets: Option<Res<'w, AtmosphereTextureAssets>>,
    skybox: Option<Res<'w, SkyboxSettings>>,
    clouds: Option<Res<'w, CloudVisibility>>,
}

impl Backdrop<'_> {
    /// Whether a pack skybox draws in the frame's dimension.
    fn has_skybox(&self, frame: AtmosphereFrame) -> bool {
        self.assets
            .as_deref()
            .is_some_and(|assets| crate::pack_skybox::face_mask(frame, assets) != 0)
            && self.skybox.as_deref().is_none_or(|skybox| skybox.visible)
    }
}

/// Highest section top with nothing but flat fog colour behind it, or `None` when the sky or
/// clouds could show at any height.
fn flat_backdrop_ceiling(
    frame: AtmosphereFrame,
    skybox: bool,
    clouds: bool,
    eye_height: f32,
) -> Option<f32> {
    let kind = frame.sky_kind();
    // The Nether never draws a pack skybox.
    if skybox && kind != SkyKind::Nether {
        return None;
    }
    let clouds = clouds && kind.has_clouds();
    let horizon_is_fog = frame.sky_horizon() == frame.fog_color();
    let flat_sky =
        frame.camera_medium() != CameraMedium::Air || (kind == SkyKind::Nether && horizon_is_fog);
    if flat_sky && !clouds {
        return Some(f32::MAX);
    }
    // Rays at or below eye level never climb to clouds over the camera.
    if clouds && eye_height > CLOUD_UNDERSIDE_Y {
        return None;
    }
    // Below eye level the open sky is its horizon colour, less stars and low sprites.
    let flat_below_eye = flat_sky
        || (kind == SkyKind::Overworld
            && horizon_is_fog
            && frame.star_brightness() <= 0.0
            && (frame.rain_level() >= CELESTIAL_FREE_RAIN
                || frame.sun_direction()[1] > HIGH_SUN_SINE));
    flat_below_eye.then_some(eye_height)
}

/// Distance past which terrain is certainly pure fog colour and farther than `reach`; `None`
/// when the fog never becomes opaque.
fn opaque_distance(start: f32, end: f32, reach: f32, eye: Vec3) -> Option<f32> {
    if !(start.is_finite() && end.is_finite() && end > 0.0 && eye.is_finite()) {
        return None;
    }
    let distance = end.max(start + MIN_FOG_SPAN).max(reach);
    // World-space distances lose precision far from the origin.
    let rounding = (eye.abs().max_element() + distance) * 8.0 * f32::EPSILON;
    Some(distance + FOG_MARGIN + rounding)
}

/// Cameras drawing the stock world. Shader packs and Enhanced replace its fog, while motion blur
/// and SMAA read the depth of fogged terrain.
type StockViews<'w, 's> = Query<
    'w,
    's,
    (Entity, &'static GlobalTransform, &'static Camera),
    (
        With<VisibleEntities>,
        Without<ShaderPackRendering>,
        Without<EnhancedRendering>,
        Without<CameraMotionBlur>,
        Without<Smaa>,
    ),
>;

/// Publishes the fog cull of each active stock camera. Culled sections stay loaded, meshed and
/// uploaded.
pub(super) fn find_fog_culls(
    backdrop: Backdrop,
    mut scenes: UnfoggedScenes,
    views: StockViews,
    mut culls: ResMut<FogCulledViews>,
    mut next: Local<Vec<(Entity, CullFog)>>,
) {
    next.clear();
    if let Some(frame) = backdrop.frame.as_deref().copied() {
        let skybox = backdrop.has_skybox(frame);
        let clouds = backdrop.clouds.as_deref().is_none_or(|clouds| clouds.0);
        for (view, transform, camera) in &views {
            let eye = transform.translation();
            let cull = camera
                .is_active
                .then(|| flat_backdrop_ceiling(frame, skybox, clouds, eye.y))
                .flatten()
                .and_then(|ceiling| {
                    let reach = scenes.reach(eye)?;
                    let distance = opaque_distance(frame.fog_start(), frame.fog_end(), reach, eye)?;
                    Some(CullFog {
                        eye: eye.to_array(),
                        distance,
                        ceiling,
                    })
                });
            next.extend(cull.map(|cull| (view, cull)));
        }
    }
    // Extraction follows changes, so an unchanged cull stays unmarked.
    if culls.0 != *next {
        std::mem::swap(&mut culls.0, &mut *next);
    }
}

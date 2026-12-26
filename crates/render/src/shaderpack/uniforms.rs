//! The standard Iris uniforms, computed once per view and frame from the extracted view and
//! [`ShaderPackFrameInputs`], and packed into each program's std140 uniform block by the
//! reflected member names and offsets.
//!
//! Matrices follow OpenGL conventions (clip depth `[-1, 1]`, right-handed view space looking
//! down -Z) because pack code reconstructs positions with them; the translator converts the
//! final clip position to wgpu's. As in Minecraft, `gbufferModelView` holds only the camera
//! rotation and positions are relative to `cameraPosition`.

use super::geometry::shadow_cull::ShadowCullSettings;
use assets::facts::java_mapping::{JavaBlockMapping, JavaDimension};
use bevy::math::{Mat3, Mat4, Quat, Vec3, Vec4};
use render_scene::shaderpack::ShaderPackFrameInputs;
use shaderpack::{
    BiomeColors, BiomeUniforms, FogMedium, SkyFogColors, SkyFogInputs, UniformBlock, UniformValue,
    ValueType,
};
#[cfg(test)]
use std::collections::BTreeSet;

mod plan;
pub(super) use plan::UniformPlans;

/// Near plane of every pack projection, as in Minecraft.
pub(crate) const GL_NEAR: f32 = 0.05;
/// Minecraft's projection far plane is four times the render distance (`far`).
pub(crate) const FAR_PLANE_SCALE: f32 = 4.0;
/// `frameCounter` wraps here, as in Iris.
const FRAME_COUNTER_PERIOD: u64 = 720_720;
/// `frameTimeCounter` restarts from 0 after an hour, as in Iris.
const FRAME_TIME_COUNTER_PERIOD: f32 = 3600.0;
/// Seconds per unit of the pack's smoothing half-lives: Iris reads `wetnessHalflife` and
/// the others in tenths of a second.
const SECONDS_PER_HALFLIFE_UNIT: f32 = 0.1;
/// Iris's default shadow near and far planes, either side of the shadow camera.
const SHADOW_NEAR_PLANE: f32 = -100.05;
const SHADOW_FAR_PLANE: f32 = 156.0;
/// A shadow plane of -1 means "the render distance", as Iris reads it.
const RENDER_DISTANCE_PLANE: f32 = -1.0;
/// Blocks per chunk, for the render distance in chunks.
const CHUNK_BLOCKS: f32 = 16.0;
/// `GL_LINEAR`, the fog mode packs see for vanilla's linear fog.
const GL_LINEAR: i32 = 0x2601;
/// Height of Bedrock's cloud layer.
const CLOUD_HEIGHT: f32 = 192.0;

/// A uniform value of any type the standard set uses.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum HostValue {
    Float(f32),
    Int(i32),
    Vec(Vec4, u8),
    IVec([i32; 4], u8),
    Mat3(Mat3),
    Mat4(Mat4),
}

impl HostValue {
    fn vec3(v: Vec3) -> Self {
        HostValue::Vec(v.extend(0.0), 3)
    }

    fn bool(b: bool) -> Self {
        HostValue::Int(i32::from(b))
    }

    /// Element `(column, row)` as f64; vectors are one column, scalars one element.
    fn element(&self, column: usize, row: usize) -> Option<f64> {
        match *self {
            HostValue::Float(v) => (column == 0 && row == 0).then_some(f64::from(v)),
            HostValue::Int(v) => (column == 0 && row == 0).then_some(f64::from(v)),
            HostValue::Vec(v, n) => {
                (column == 0 && row < usize::from(n)).then(|| f64::from(v[row]))
            }
            HostValue::IVec(v, n) => {
                (column == 0 && row < usize::from(n)).then(|| f64::from(v[row]))
            }
            HostValue::Mat3(m) => (column < 3 && row < 3).then(|| f64::from(m.col(column)[row])),
            HostValue::Mat4(m) => (column < 4 && row < 4).then(|| f64::from(m.col(column)[row])),
        }
    }

    /// The value custom uniform expressions see; matrices are not visible to them.
    pub(crate) fn to_custom(self) -> Option<UniformValue> {
        Some(match self {
            HostValue::Float(v) => UniformValue::Float(v),
            HostValue::Int(v) => UniformValue::Int(v),
            HostValue::Vec(v, 2) => UniformValue::Vec2([v.x, v.y]),
            HostValue::Vec(v, 3) => UniformValue::Vec3([v.x, v.y, v.z]),
            HostValue::Vec(v, _) => UniformValue::Vec4(v.to_array()),
            HostValue::IVec(v, 2) => UniformValue::Vec2([v[0] as f32, v[1] as f32]),
            HostValue::IVec(v, 3) => UniformValue::Vec3([v[0] as f32, v[1] as f32, v[2] as f32]),
            HostValue::IVec(v, _) => UniformValue::Vec4(v.map(|c| c as f32)),
            HostValue::Mat3(_) | HostValue::Mat4(_) => return None,
        })
    }

    pub(crate) fn from_custom(value: UniformValue) -> Self {
        match value {
            UniformValue::Bool(b) => HostValue::bool(b),
            UniformValue::Int(v) => HostValue::Int(v),
            UniformValue::Float(v) => HostValue::Float(v),
            UniformValue::Vec2([x, y]) => HostValue::Vec(Vec4::new(x, y, 0.0, 0.0), 2),
            UniformValue::Vec3([x, y, z]) => HostValue::Vec(Vec4::new(x, y, z, 0.0), 3),
            UniformValue::Vec4(v) => HostValue::Vec(Vec4::from_array(v), 4),
        }
    }
}

/// An OpenGL perspective projection with the given focal lengths and planes.
pub(crate) fn gl_perspective(focal: [f32; 2], near: f32, far: f32) -> Mat4 {
    Mat4::from_cols(
        Vec4::new(focal[0], 0.0, 0.0, 0.0),
        Vec4::new(0.0, focal[1], 0.0, 0.0),
        Vec4::new(0.0, 0.0, -(far + near) / (far - near), -1.0),
        Vec4::new(0.0, 0.0, -2.0 * far * near / (far - near), 0.0),
    )
}

/// An OpenGL orthographic projection (`glOrtho`).
pub(crate) fn gl_ortho(left: f32, right: f32, bottom: f32, top: f32, near: f32, far: f32) -> Mat4 {
    Mat4::from_cols(
        Vec4::new(2.0 / (right - left), 0.0, 0.0, 0.0),
        Vec4::new(0.0, 2.0 / (top - bottom), 0.0, 0.0),
        Vec4::new(0.0, 0.0, -2.0 / (far - near), 0.0),
        Vec4::new(
            -(right + left) / (right - left),
            -(top + bottom) / (top - bottom),
            -(far + near) / (far - near),
            1.0,
        ),
    )
}

/// Pack constants and `shaders.properties` settings the uniforms depend on.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct PackSettings {
    /// `const float sunPathRotation`, degrees.
    pub sun_path_rotation: f32,
    /// Shared shadow projection and culling directives.
    pub shadow: ShadowCullSettings,
    /// `const float shadowIntervalSize`: shadow camera snapping, blocks.
    pub shadow_interval: f32,
    /// `wetnessHalflife`, `drynessHalflife`, `eyeBrightnessHalflife` and
    /// `centerDepthHalflife`, seconds.
    pub wetness_halflife: f32,
    pub dryness_halflife: f32,
    pub eye_brightness_halflife: f32,
    pub center_depth_halflife: f32,
    /// `shadowNearPlane` and `shadowFarPlane`: the shadow projection's depth range around
    /// the shadow camera, blocks; -1 stands for the render distance.
    pub shadow_near_plane: f32,
    pub shadow_far_plane: f32,
}

impl Default for PackSettings {
    fn default() -> Self {
        Self {
            sun_path_rotation: 0.0,
            shadow: ShadowCullSettings::default(),
            shadow_interval: 2.0,
            wetness_halflife: 600.0 * SECONDS_PER_HALFLIFE_UNIT,
            dryness_halflife: 200.0 * SECONDS_PER_HALFLIFE_UNIT,
            eye_brightness_halflife: 10.0 * SECONDS_PER_HALFLIFE_UNIT,
            center_depth_halflife: SECONDS_PER_HALFLIFE_UNIT,
            shadow_near_plane: SHADOW_NEAR_PLANE,
            shadow_far_plane: SHADOW_FAR_PLANE,
        }
    }
}

impl PackSettings {
    /// Reads the settings from active `const` directives, as Iris does. Iris's
    /// `drynessHalflife` directive sets the wetness half-life (after `wetnessHalflife`, so it
    /// wins) and leaves the dryness one at its default; packs tuned on Iris see that, so it
    /// is kept.
    pub(crate) fn read<'a>(consts: impl Iterator<Item = &'a shaderpack::ConstDirective>) -> Self {
        let mut s = Self::default();
        let number = |v: &str| v.trim().trim_end_matches(['f', 'F']).parse::<f32>().ok();
        let mut dryness = None;
        for c in consts {
            let (slot, scale) = match c.name.as_str() {
                "sunPathRotation" => (&mut s.sun_path_rotation, 1.0),
                "shadowDistance" => (&mut s.shadow.shadow_distance, 1.0),
                "shadowIntervalSize" => (&mut s.shadow_interval, 1.0),
                "shadowNearPlane" => (&mut s.shadow_near_plane, 1.0),
                "shadowFarPlane" => (&mut s.shadow_far_plane, 1.0),
                "shadowDistanceRenderMul" => (&mut s.shadow.render_mul, 1.0),
                "voxelDistance" => (&mut s.shadow.voxel_distance, 1.0),
                "wetnessHalflife" => (&mut s.wetness_halflife, SECONDS_PER_HALFLIFE_UNIT),
                "drynessHalflife" => {
                    dryness = number(&c.value).or(dryness);
                    continue;
                }
                "eyeBrightnessHalflife" => {
                    (&mut s.eye_brightness_halflife, SECONDS_PER_HALFLIFE_UNIT)
                }
                "centerDepthHalflife" => (&mut s.center_depth_halflife, SECONDS_PER_HALFLIFE_UNIT),
                _ => continue,
            };
            if let Some(v) = number(&c.value) {
                *slot = v * scale;
            }
        }
        if let Some(dryness) = dryness {
            s.wetness_halflife = dryness * SECONDS_PER_HALFLIFE_UNIT;
        }
        s
    }
}

/// The camera of one view.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct ViewCamera {
    pub position: Vec3,
    pub rotation: Quat,
    /// Horizontal and vertical focal lengths of the view's projection.
    pub focal: [f32; 2],
    pub screen: [u32; 2],
}

/// Values that persist from frame to frame for one view, from the pack's load on (Iris
/// restarts them when it creates a pipeline).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct UniformHistory {
    pub previous: Option<(Mat4, Mat4, Vec3)>,
    pub wetness: f32,
    pub eye_brightness: [f32; 2],
    /// Seconds of frame time since the pack loaded, wrapped to 0 after an hour.
    pub frame_time_counter: f32,
    pub frame: u64,
    pub started: bool,
}

/// Frame timing from the render-world clock.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct FrameClock {
    /// Seconds since the previous frame.
    pub delta_seconds: f32,
}

/// The share of the gap to a new value that Iris's exponential smoothing closes in `delta`
/// seconds, halving it every `halflife` seconds.
pub(crate) fn smoothing_share(delta: f32, halflife: f32) -> f32 {
    if halflife <= 0.0 {
        return 1.0;
    }
    1.0 - (-std::f32::consts::LN_2 / halflife * delta).exp()
}

/// Iris's exponential smoothing: each frame moves `current` towards `target` by
/// [`smoothing_share`], interpolated as Iris writes it so the value settles exactly on a
/// steady target.
fn smooth(current: f32, target: f32, delta: f32, halflife: f32) -> f32 {
    let share = smoothing_share(delta, halflife);
    (1.0 - share) * current + share * target
}

/// Java's `skyColor` and `fogColor` for a camera with `rotation` at `position`.
pub(crate) fn sky_fog(
    game: &ShaderPackFrameInputs,
    rotation: Quat,
    position: Vec3,
) -> SkyFogColors {
    let mapping = JavaBlockMapping::pinned().ok();
    let dimension = match game.dimension {
        1 => JavaDimension::Nether,
        2 => JavaDimension::End,
        _ => JavaDimension::Overworld,
    };
    let biome = mapping
        .and_then(|mapping| {
            BiomeColors::blend(game.sky_biomes.iter().filter_map(|&(biome, weight)| {
                Some((BiomeColors::at(mapping, biome, dimension)?, weight))
            }))
            .or_else(|| BiomeColors::fallback(mapping, dimension))
        })
        .unwrap_or(BiomeColors {
            sky: [0.0; 3],
            fog: [0.0; 3],
            water_fog: [0.0; 3],
        });
    shaderpack::sky_fog(&SkyFogInputs {
        biome,
        dimension,
        celestial_angle: game.celestial_angle,
        rain: game.rain_strength,
        thunder: game.thunder_strength,
        render_distance_chunks: game.render_distance / CHUNK_BLOCKS,
        look: (rotation * Vec3::NEG_Z).to_array(),
        camera_y: position.y,
        void_darkness_range: game.void_darkness_range,
        medium: match game.eye_medium {
            1 => FogMedium::Water,
            2 => FogMedium::Lava,
            3 => FogMedium::PowderSnow,
            _ => FogMedium::Air,
        },
        night_vision: game.night_vision,
    })
}

/// The standard uniforms of one view for one frame.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct FrameUniforms {
    camera: ViewCamera,
    game: ShaderPackFrameInputs,
    model_view: Mat4,
    projection: Mat4,
    previous: (Mat4, Mat4, Vec3),
    shadow_model_view: Mat4,
    shadow_projection: Mat4,
    sun: Vec3,
    moon: Vec3,
    up: Vec3,
    sun_angle: f32,
    shadow_angle: f32,
    wetness: f32,
    eye_brightness_smooth: [i32; 2],
    /// This frame's share of the step towards the new `centerDepthSmooth` sample, which
    /// the GPU applies ([`super::center_depth`]); 1 restarts from the sample.
    center_depth_share: f32,
    frame_counter: i32,
    frame_time: f32,
    frame_time_counter: f32,
    biome: BiomeUniforms,
    sky_fog: SkyFogColors,
}

impl FrameUniforms {
    /// Computes this frame's values and advances `history`.
    pub(crate) fn new(
        camera: ViewCamera,
        game: &ShaderPackFrameInputs,
        settings: &PackSettings,
        clock: FrameClock,
        history: &mut UniformHistory,
    ) -> Self {
        let far = game.render_distance.max(16.0);
        let model_view = Mat4::from_quat(camera.rotation.inverse());
        let projection = gl_perspective(camera.focal, GL_NEAR, far * FAR_PLANE_SCALE);
        let sky_angle = game.celestial_angle;
        let sun_angle = if sky_angle < 0.75 {
            sky_angle + 0.25
        } else {
            sky_angle - 0.75
        };
        let shadow_angle = if sun_angle > 0.5 {
            sun_angle - 0.5
        } else {
            sun_angle
        };
        let celestial = model_view
            * Mat4::from_rotation_y((-90.0f32).to_radians())
            * Mat4::from_rotation_z(settings.sun_path_rotation.to_radians())
            * Mat4::from_rotation_x((sky_angle * 360.0).to_radians());
        let sun = celestial.transform_vector3(Vec3::new(0.0, 100.0, 0.0));
        let moon = -sun;
        let up = model_view.transform_vector3(Vec3::new(0.0, 100.0, 0.0));
        // Iris's shadow camera sits at the camera, looking down, turned with the shadow angle
        // so that the direction to the shadow light (`shadowLightPosition`) is its +Z, and
        // shifted by the camera's place within a shadow interval so the map moves in whole
        // intervals. `shadowAngle` is 0.25 at noon, a quarter turn ahead of the sky angle.
        let interval = settings.shadow_interval;
        let snap = |v: f32| {
            if interval == 0.0 {
                0.0
            } else {
                v % interval - interval * 0.5
            }
        };
        let shadow_model_view = Mat4::from_rotation_x(90.0f32.to_radians())
            * Mat4::from_rotation_z(((shadow_angle - 0.25) * -360.0).to_radians())
            * Mat4::from_rotation_x(settings.sun_path_rotation.to_radians())
            * Mat4::from_translation(Vec3::new(
                snap(camera.position.x),
                snap(camera.position.y),
                snap(camera.position.z),
            ));
        let d = settings.shadow.shadow_distance;
        let plane = |plane: f32, sign: f32| {
            if plane == RENDER_DISTANCE_PLANE {
                sign * game.render_distance
            } else {
                plane
            }
        };
        let shadow_projection = gl_ortho(
            -d,
            d,
            -d,
            d,
            plane(settings.shadow_near_plane, -1.0),
            plane(settings.shadow_far_plane, 1.0),
        );
        let delta = clock.delta_seconds.max(0.0);
        let rain = game.rain_strength;
        let brightness = game.eye_brightness.map(|v| v as f32);
        let center_depth_share = if history.started {
            smoothing_share(delta, settings.center_depth_halflife)
        } else {
            1.0
        };
        if history.started {
            let halflife = if rain > history.wetness {
                settings.wetness_halflife
            } else {
                settings.dryness_halflife
            };
            history.wetness = smooth(history.wetness, rain, delta, halflife);
            for (smoothed, target) in history.eye_brightness.iter_mut().zip(brightness) {
                *smoothed = smooth(*smoothed, target, delta, settings.eye_brightness_halflife);
            }
            history.frame_time_counter += delta;
            if history.frame_time_counter >= FRAME_TIME_COUNTER_PERIOD {
                history.frame_time_counter = 0.0;
            }
        } else {
            history.wetness = rain;
            history.eye_brightness = brightness;
            history.started = true;
        }
        let previous = history
            .previous
            .unwrap_or((model_view, projection, camera.position));
        history.previous = Some((model_view, projection, camera.position));
        let frame_counter = (history.frame % FRAME_COUNTER_PERIOD) as i32;
        history.frame = history.frame.wrapping_add(1);
        Self {
            camera,
            game: *game,
            model_view,
            projection,
            previous,
            shadow_model_view,
            shadow_projection,
            sun,
            moon,
            up,
            sun_angle,
            shadow_angle,
            wetness: history.wetness,
            // Iris truncates the smoothed brightness to whole steps.
            eye_brightness_smooth: history.eye_brightness.map(|v| v as i32),
            center_depth_share,
            frame_counter,
            frame_time: delta,
            frame_time_counter: game
                .frame_time_counter
                .unwrap_or(history.frame_time_counter),
            biome: game
                .biome
                .and_then(|biome| {
                    let mapping = JavaBlockMapping::pinned().ok()?;
                    BiomeUniforms::at(mapping, biome, game.biome_block_y)
                })
                .unwrap_or(BiomeUniforms::NONE),
            sky_fog: sky_fog(game, camera.rotation, camera.position),
        }
    }

    /// `gbufferModelView`: the camera rotation.
    pub(crate) fn model_view(&self) -> Mat4 {
        self.model_view
    }

    /// `gbufferProjection`.
    pub(crate) fn projection(&self) -> Mat4 {
        self.projection
    }

    /// This frame's share of the step `centerDepthSmooth` takes towards its new sample.
    pub(crate) fn center_depth_share(&self) -> f32 {
        self.center_depth_share
    }

    /// `shadowModelView`.
    pub(crate) fn shadow_model_view(&self) -> Mat4 {
        self.shadow_model_view
    }

    /// `shadowProjection`.
    pub(crate) fn shadow_projection(&self) -> Mat4 {
        self.shadow_projection
    }

    /// The value of a standard uniform, or `None` for names outside the standard set.
    /// Legacy and core-profile matrices take their full-screen pass values (identity
    /// model-view, unit-square orthographic projection); geometry draws override them with
    /// [`DrawUniforms`].
    pub(crate) fn value(&self, name: &str) -> Option<HostValue> {
        Self::reader(name).map(|read| read(self))
    }

    /// Resolves a reflected name once, leaving only the frame-dependent calculation.
    fn reader(name: &str) -> Option<fn(&Self) -> HostValue> {
        use HostValue::{Float, Int, Mat3 as M3, Mat4 as M4};
        fn ivec3(v: Vec3) -> HostValue {
            let f = v.floor();
            HostValue::IVec([f.x as i32, f.y as i32, f.z as i32, 0], 3)
        }
        fn fract(v: Vec3) -> HostValue {
            HostValue::vec3(v - v.floor())
        }
        fn fog_density(f: &FrameUniforms) -> HostValue {
            Float(1.0 / (f.game.fog_range[1] - f.game.fog_range[0]).max(1e-3))
        }
        Some(match name {
            "gbufferModelView" => |f| M4(f.model_view),
            "gbufferModelViewInverse" => |f| M4(f.model_view.inverse()),
            "gbufferProjection" => |f| M4(f.projection),
            "gbufferProjectionInverse" => |f| M4(f.projection.inverse()),
            "gbufferPreviousModelView" => |f| M4(f.previous.0),
            "gbufferPreviousProjection" => |f| M4(f.previous.1),
            "shadowModelView" => |f| M4(f.shadow_model_view),
            "shadowModelViewInverse" => |f| M4(f.shadow_model_view.inverse()),
            "shadowProjection" => |f| M4(f.shadow_projection),
            "shadowProjectionInverse" => |f| M4(f.shadow_projection.inverse()),
            "iris_ModelViewMat"
            | "iris_ModelViewMatInverse"
            | "modelViewMatrix"
            | "modelViewMatrixInverse"
            | "iris_TextureMat"
            | "textureMatrix" => |_| M4(Mat4::IDENTITY),
            "iris_ProjMat" | "projectionMatrix" => |_| M4(gl_ortho(0.0, 1.0, 0.0, 1.0, -1.0, 1.0)),
            "iris_ProjMatInverse" | "projectionMatrixInverse" => {
                |_| M4(gl_ortho(0.0, 1.0, 0.0, 1.0, -1.0, 1.0).inverse())
            }
            "iris_NormalMat" | "normalMatrix" => |_| M3(Mat3::IDENTITY),
            "chunkOffset" => |_| HostValue::vec3(Vec3::ZERO),
            "renderStage" => |_| Int(0),
            "atlasSize" => |_| HostValue::IVec([0; 4], 2),
            "iris_Fog.color" => |f| HostValue::Vec(Vec3::from(f.sky_fog.fog).extend(1.0), 4),
            "iris_Fog.density" | "fogDensity" | "iris_Fog.scale" => fog_density,
            "iris_Fog.start" | "fogStart" => |f| Float(f.game.fog_range[0]),
            "iris_Fog.end" | "fogEnd" => |f| Float(f.game.fog_range[1]),
            "fogMode" => |_| Int(GL_LINEAR),
            "fogShape" => |_| Int(0),
            "cameraPosition" | "eyePosition" => |f| HostValue::vec3(f.camera.position),
            "cameraPositionInt" => |f| ivec3(f.camera.position),
            "cameraPositionFract" => |f| fract(f.camera.position),
            "previousCameraPosition" => |f| HostValue::vec3(f.previous.2),
            "previousCameraPositionInt" => |f| ivec3(f.previous.2),
            "previousCameraPositionFract" => |f| fract(f.previous.2),
            "eyeAltitude" => |f| Float(f.camera.position.y),
            "sunPosition" => |f| HostValue::vec3(f.sun),
            "moonPosition" => |f| HostValue::vec3(f.moon),
            "shadowLightPosition" => {
                |f| HostValue::vec3(if f.sun_angle <= 0.5 { f.sun } else { f.moon })
            }
            "upPosition" => |f| HostValue::vec3(f.up),
            "sunAngle" => |f| Float(f.sun_angle),
            "shadowAngle" => |f| Float(f.shadow_angle),
            "worldTime" => |f| Int(f.game.world_time),
            "worldDay" => |f| Int(f.game.world_day),
            "moonPhase" => |f| Int(f.game.moon_phase),
            "frameCounter" => |f| Int(f.frame_counter),
            "frameTime" => |f| Float(f.frame_time),
            "frameTimeCounter" => |f| Float(f.frame_time_counter),
            "viewWidth" => |f| Float(f.camera.screen[0] as f32),
            "viewHeight" => |f| Float(f.camera.screen[1] as f32),
            "aspectRatio" => {
                |f| Float(f.camera.screen[0] as f32 / f.camera.screen[1].max(1) as f32)
            }
            "near" => |_| Float(GL_NEAR),
            "far" => |f| Float(f.game.render_distance),
            "rainStrength" => |f| Float(f.game.rain_strength),
            "thunderStrength" => |f| Float(f.game.thunder_strength),
            "wetness" => |f| Float(f.wetness),
            "eyeBrightness" => |f| {
                HostValue::IVec(
                    [f.game.eye_brightness[0], f.game.eye_brightness[1], 0, 0],
                    2,
                )
            },
            "eyeBrightnessSmooth" => |f| {
                HostValue::IVec(
                    [f.eye_brightness_smooth[0], f.eye_brightness_smooth[1], 0, 0],
                    2,
                )
            },
            "isEyeInWater" => |f| Int(f.game.eye_medium),
            "skyColor" => |f| HostValue::vec3(Vec3::from(f.sky_fog.sky)),
            "fogColor" => |f| HostValue::vec3(Vec3::from(f.sky_fog.fog)),
            // A placeholder: full-screen passes get the GPU-smoothed value copied over it
            // (`center_depth`); geometry programs keep 0, as Iris binds none for them.
            super::center_depth::UNIFORM => |_| Float(0.0),
            "nightVision" => |f| Float(f.game.night_vision),
            "blindness" => |f| Float(f.game.blindness),
            "darknessFactor" => |f| Float(f.game.darkness),
            "darknessLightFactor" => |_| Float(0.0),
            "heldItemId" => |f| Int(f.game.held_item_id),
            "heldBlockLightValue" => |f| Int(f.game.held_block_light),
            "heldItemId2" => |f| Int(f.game.held_item_id2),
            "heldBlockLightValue2" => |f| Int(f.game.held_block_light2),
            "currentPlayerHealth" => |f| Float(f.game.player_health),
            "currentPlayerHunger" => |f| Float(f.game.player_hunger),
            "currentPlayerAir" => |f| Float(f.game.player_air),
            "maxPlayerHealth" => |_| Float(20.0),
            "maxPlayerHunger" => |_| Float(20.0),
            "maxPlayerAir" => |_| Float(300.0),
            "biome" => |f| Int(f.biome.biome),
            "biome_category" => |f| Int(f.biome.category),
            "biome_precipitation" => |f| Int(f.biome.precipitation),
            "temperature" => |f| Float(f.biome.temperature),
            "rainfall" => |f| Float(f.biome.rainfall),
            "relativeEyePosition" => |_| HostValue::vec3(Vec3::ZERO),
            "lightningBoltPosition" => |_| HostValue::Vec(Vec4::ZERO, 4),
            "is_sneaking" => |f| HostValue::bool(f.game.sneaking),
            "is_sprinting" => |f| HostValue::bool(f.game.sprinting),
            "is_hurt" => |f| HostValue::bool(f.game.hurt),
            "is_burning" => |f| HostValue::bool(f.game.on_fire),
            "is_on_ground" => |f| HostValue::bool(f.game.on_ground),
            "is_invisible" => |_| HostValue::bool(false),
            "isRightHanded" => |_| HostValue::bool(true),
            "hideGUI" => |_| Int(0),
            "screenBrightness" => |_| Float(0.5),
            "hasSkylight" => |f| HostValue::bool(f.game.dimension == 0),
            "hasCeiling" => |f| HostValue::bool(f.game.dimension == 1),
            "ambientLight" => |f| Float(if f.game.dimension == 1 { 0.1 } else { 0.0 }),
            "bedrockLevel" => |f| Int(f.game.bedrock_level),
            "cloudHeight" => |_| Float(CLOUD_HEIGHT),
            // Outside actor draws, which patch their own: no entity, block entity or item.
            "entityId" | "blockEntityId" | "currentRenderedItemId" => |_| Int(-1),
            "entityColor" => |_| HostValue::Vec(Vec4::ZERO, 4),
            "alphaTestRef" => |_| Float(0.0),
            _ => return None,
        })
    }
}

/// The fixed-function state Iris sets per geometry draw: its model-view and projection
/// matrices, the terrain origin relative to the camera, the render stage and the entity id.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct DrawUniforms {
    /// Model-view without the chunk offset (`gbufferModelView`, or `shadowModelView` in the
    /// shadow pass): the core profile's `modelViewMatrix`.
    pub model_view: Mat4,
    pub projection: Mat4,
    /// `chunkOffset`: where vertex positions are relative to, from the camera.
    pub chunk_offset: Vec3,
    /// `renderStage`.
    pub render_stage: i32,
    /// Lightmap coordinates are raw `light × 16` values through `gl_TextureMatrix[1]`.
    pub lightmap_matrix: bool,
    /// `atlasSize`: the bound atlas's size, zero for draws without one.
    pub atlas_size: [i32; 2],
    /// `entityId`: the drawn entity's `entity.properties` id, Iris's -1 outside entities.
    pub entity_id: i32,
    /// `alphaTestRef`: the draw's alpha test threshold for cutout discarding.
    pub alpha_test_ref: f32,
}

impl DrawUniforms {
    /// The value this draw gives `name`, or `None` to use the frame's.
    ///
    /// The legacy `gl_ModelViewMatrix` folds in the chunk offset so `gl_ModelViewMatrix *
    /// gl_Vertex` places origin-relative vertices; the core `modelViewMatrix` does not, as
    /// core programs add `chunkOffset` to `vaPosition` themselves.
    pub(crate) fn value(&self, name: &str) -> Option<HostValue> {
        Self::reader(name, self.lightmap_matrix).map(|read| read(self))
    }

    /// Draw-specific readers take precedence over custom and frame values.
    fn reader(name: &str, lightmap: bool) -> Option<fn(&Self) -> HostValue> {
        use HostValue::{Mat3 as M3, Mat4 as M4};
        fn legacy(draw: &DrawUniforms) -> Mat4 {
            draw.model_view * Mat4::from_translation(draw.chunk_offset)
        }
        Some(match name {
            "iris_ModelViewMat" => |d| M4(legacy(d)),
            "iris_ModelViewMatInverse" => |d| M4(legacy(d).inverse()),
            "modelViewMatrix" => |d| M4(d.model_view),
            "modelViewMatrixInverse" => |d| M4(d.model_view.inverse()),
            "iris_ProjMat" | "projectionMatrix" => |d| M4(d.projection),
            "iris_ProjMatInverse" | "projectionMatrixInverse" => |d| M4(d.projection.inverse()),
            "iris_NormalMat" | "normalMatrix" => {
                |d| M3(Mat3::from_mat4(d.model_view).inverse().transpose())
            }
            "iris_TextureMat[1]" if lightmap => |_| M4(super::geometry::LIGHTMAP_TEXTURE_MATRIX),
            "chunkOffset" => |d| HostValue::vec3(d.chunk_offset),
            "renderStage" => |d| HostValue::Int(d.render_stage),
            "atlasSize" => |d| HostValue::IVec([d.atlas_size[0], d.atlas_size[1], 0, 0], 2),
            "entityId" => |d| HostValue::Int(d.entity_id),
            "alphaTestRef" => |d| HostValue::Float(d.alpha_test_ref),
            _ => return None,
        })
    }
}

/// Packs `block` from `lookup` into `out` (resized to the block size). Members whose name
/// `lookup` does not know are zero-filled and added to `unknown`.
#[cfg(test)]
pub(crate) fn pack_block(
    block: &UniformBlock,
    lookup: &dyn Fn(&str) -> Option<HostValue>,
    out: &mut Vec<u8>,
    unknown: &mut BTreeSet<String>,
) {
    out.clear();
    out.resize(block.size as usize, 0);
    for member in &block.members {
        let (count, stride) = member.array.unwrap_or((1, 0));
        for element in 0..count {
            let value = if member.array.is_some() {
                lookup(&format!("{}[{element}]", member.name)).or_else(|| lookup(&member.name))
            } else {
                lookup(&member.name)
            };
            let Some(value) = value else {
                unknown.insert(member.name.clone());
                break;
            };
            let offset = member.offset as usize + (element * stride) as usize;
            write_value(out, offset, member.ty, &value);
        }
    }
}

/// Resolves one loose uniform or indexed element to its std140 destination.
fn patch_slot(block: &UniformBlock, name: &str) -> Option<(usize, ValueType)> {
    let (base, element) = match name.split_once('[') {
        Some((base, rest)) => (base, Some(rest.trim_end_matches(']').parse::<u32>().ok()?)),
        None => (name, None),
    };
    let member = block.members.iter().find(|m| m.name == base)?;
    let offset = match (member.array, element) {
        (Some((count, stride)), Some(element)) if element < count => {
            member.offset + element * stride
        }
        (_, None) => member.offset,
        _ => return None,
    };
    Some((offset as usize, member.ty))
}

/// Overwrites named members of a packed block, leaving unknown names alone.
pub(crate) fn patch_block(block: &UniformBlock, values: &[(&str, HostValue)], out: &mut [u8]) {
    for (name, value) in values {
        if let Some((offset, ty)) = patch_slot(block, name) {
            write_value(out, offset, ty, value);
        }
    }
}

/// Writes `value` converted to `ty` at `offset` with std140 matrix column strides.
fn write_value(out: &mut [u8], offset: usize, ty: ValueType, value: &HostValue) {
    let (columns, rows, scalar) = match ty {
        ValueType::Scalar(s) => (1, 1, s),
        ValueType::Vector { size, scalar } => (1, usize::from(size), scalar),
        ValueType::Matrix {
            columns,
            rows,
            scalar,
        } => (usize::from(columns), usize::from(rows), scalar),
    };
    for column in 0..columns {
        for row in 0..rows {
            let Some(v) = value.element(column, row) else {
                continue;
            };
            let at = offset + column * 16 + row * 4;
            let bytes = match scalar {
                shaderpack::ScalarType::Float => (v as f32).to_le_bytes(),
                shaderpack::ScalarType::Int | shaderpack::ScalarType::Bool => {
                    (v as i32).to_le_bytes()
                }
                shaderpack::ScalarType::Uint => (v.max(0.0) as u32).to_le_bytes(),
                // Pipeline layout admission rejects widths the host does not supply.
                _ => continue,
            };
            if let Some(slot) = out.get_mut(at..at + 4) {
                slot.copy_from_slice(&bytes);
            }
        }
    }
}

#[cfg(test)]
mod tests;

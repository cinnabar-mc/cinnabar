use bevy::platform::collections::HashMap;

use bevy::prelude::{
    Add, Entity, Has, On, Query, Remove, Res, ResMut, Resource, Transform, Visibility, With,
};
use chunk_pipeline::{CaveVisibilityRebuild, CaveVisibilityWork, CaveVisibleSet, WorldStream};
use render_scene::{
    ChunkRenderInstance, RuntimeStage, RuntimeStageProfiler, shaderpack::ShaderPackRendering,
};
use world::SubChunkKey;

use diagnostics::metrics::{DiagnosticQuadTracker, MetricsCollector};
use {
    crate::{ClientWorld, camera_sub_chunk_key},
    client_presentation::camera::FlyCamera,
};

#[cfg(feature = "developer-control")]
mod telemetry;

#[derive(Resource, Default)]
pub struct CaveVisibilityCache {
    pub camera: Option<SubChunkKey>,
    pub graph_generation: Option<u64>,
    pub visible: CaveVisibleSet,
    next_visible: CaveVisibleSet,
    scratch: chunk_pipeline::CaveVisibilityScratch,
    rebuild: CaveVisibilityRebuild,
    /// Rendered entity per sub-chunk; trusted keys use Bevy's fixed fast hasher, since every
    /// chunk spawn, despawn and visibility flip looks one up.
    pub rendered: HashMap<SubChunkKey, Entity>,
    pub visible_rendered: usize,
    pub initialized: bool,
    #[cfg(feature = "developer-control")]
    telemetry: telemetry::CaveFrameTrace,
}

impl CaveVisibilityCache {
    /// Restores hidden sections and discards the proof before culling can be enabled again.
    fn show_all(&mut self, mut set: impl FnMut(Entity, bool)) {
        if !self.initialized {
            return;
        }
        for (key, &entity) in &self.rendered {
            if !self.visible.contains(key) {
                set(entity, true);
            }
        }
        self.initialized = false;
        self.visible_rendered = self.rendered.len();
        self.camera = None;
        self.graph_generation = None;
        self.scratch = Default::default();
    }

    pub fn is_visible(&self, key: SubChunkKey) -> bool {
        !self.initialized || self.visible.contains(&key)
    }

    /// Publishes an update: `next_visible` when it was `rebuilt`, otherwise its own changes.
    fn publish(&mut self, rebuilt: bool, set: impl FnMut(Entity, bool)) {
        if rebuilt {
            self.publish_next(set);
        } else {
            self.publish_changes(set);
        }
    }

    /// Adopts `next_visible`, calling `set` only for rendered entities whose visibility flips.
    /// An equal set is adopted too: it alone knows which sections are only camera neighbours.
    fn publish_next(&mut self, mut set: impl FnMut(Entity, bool)) {
        std::mem::swap(&mut self.visible, &mut self.next_visible);
        if !std::mem::replace(&mut self.initialized, true) {
            // Everything counted as visible until the first result.
            self.visible_rendered = 0;
            for (key, &entity) in &self.rendered {
                let visible = self.visible.contains(key);
                if !visible {
                    set(entity, false);
                }
                self.visible_rendered += usize::from(visible);
            }
            return;
        }
        let (previous, current) = (&self.next_visible, &self.visible);
        if previous == current {
            return;
        }
        for (key, visible) in previous
            .iter()
            .filter(|key| !current.contains(key))
            .map(|key| (key, false))
            .chain(
                current
                    .iter()
                    .filter(|key| !previous.contains(key))
                    .map(|key| (key, true)),
            )
        {
            if let Some(&entity) = self.rendered.get(&key) {
                set(entity, visible);
                if visible {
                    self.visible_rendered += 1;
                } else {
                    self.visible_rendered = self.visible_rendered.saturating_sub(1);
                }
            }
        }
    }

    /// Publishes an incremental update by visiting only the keys it changed.
    fn publish_changes(&mut self, mut set: impl FnMut(Entity, bool)) {
        for key in self.scratch.removed_visible() {
            if let Some(&entity) = self.rendered.get(key) {
                set(entity, false);
                self.visible_rendered = self.visible_rendered.saturating_sub(1);
            }
        }
        for key in self.scratch.added_visible() {
            if let Some(&entity) = self.rendered.get(key) {
                set(entity, true);
                self.visible_rendered += 1;
            }
        }
    }

    /// Hides a box only with a current camera and graph result, when every
    /// sub-chunk it touches is known and invisible.
    pub fn hides_box(
        &self,
        camera: SubChunkKey,
        generation: u64,
        known: impl Fn(SubChunkKey) -> bool,
        low: [f32; 3],
        high: [f32; 3],
    ) -> bool {
        if low.iter().chain(&high).any(|value| !value.is_finite()) {
            return false;
        }
        let section = |value: f32| (value.floor() as i32).div_euclid(16);
        self.hides_sections(
            camera,
            generation,
            known,
            low.map(section),
            high.map(section),
        )
    }

    /// [`Self::hides_box`] over the sub-chunk coordinates `low..=high` on each axis.
    pub fn hides_sections(
        &self,
        camera: SubChunkKey,
        generation: u64,
        known: impl Fn(SubChunkKey) -> bool,
        low: [i32; 3],
        high: [i32; 3],
    ) -> bool {
        if !self.initialized
            || self.camera != Some(camera)
            || self.graph_generation != Some(generation)
        {
            return false;
        }
        for x in low[0]..=high[0] {
            for y in low[1]..=high[1] {
                for z in low[2]..=high[2] {
                    let key = SubChunkKey::new(camera.dimension, x, y, z);
                    if !known(key) || self.visible.contains(&key) {
                        return false;
                    }
                }
            }
        }
        true
    }
}

#[derive(Resource)]
pub struct AppMetrics(pub MetricsCollector);

#[derive(Resource, Default)]
pub struct DiagnosticQuads(pub DiagnosticQuadTracker);

/// Shader-pack cameras cull by Sodium's rule, as Java Iris draws; see
/// [`chunk_pipeline::CaveVisibilityScratch::set_outward_only`].
pub fn refresh_cave_visibility(
    client_world: Res<ClientWorld>,
    settings: Res<client_state::RuntimeSettings>,
    preference: Option<ResMut<render_scene::ChunkOcclusionCulling>>,
    camera: Query<(&Transform, Has<ShaderPackRendering>), With<FlyCamera>>,
    mut cache: ResMut<CaveVisibilityCache>,
    mut chunks: Query<&mut Visibility, With<ChunkRenderInstance>>,
    profiler: Option<Res<RuntimeStageProfiler>>,
) {
    let _timer = profiler
        .as_deref()
        .map(|profiler| profiler.time(RuntimeStage::CaveVisibility));
    let enabled = settings
        .user_settings_update()
        .1
        .video
        .chunk_occlusion_culling;
    if let Some(mut preference) = preference
        && preference.0 != enabled
    {
        preference.0 = enabled;
    }
    if !enabled {
        cache.show_all(|entity, _| {
            if let Ok(mut visibility) = chunks.get_mut(entity) {
                *visibility = Visibility::Inherited;
            }
        });
        cache.rebuild = CaveVisibilityRebuild::default();
        return;
    }
    #[cfg(feature = "developer-control")]
    let started = web_time::Instant::now();
    let work = match (client_world.stream(), camera.single()) {
        (Some(stream), Ok((camera, shader_pack))) => {
            cache.scratch.set_outward_only(shader_pack);
            refresh_visible(
                stream,
                camera_sub_chunk_key(stream.current_dimension(), camera.translation),
                shader_pack,
                &mut cache,
                &mut chunks,
            )
        }
        _ => CaveVisibilityWork::default(),
    };
    #[cfg(feature = "developer-control")]
    {
        let camera = cache.camera;
        cache.telemetry.record(camera, work, started.elapsed());
    }
    #[cfg(not(feature = "developer-control"))]
    let _ = work;
}

/// Updates traversal and publishes only entities whose cave visibility changed.
fn refresh_visible(
    stream: &WorldStream,
    camera_key: SubChunkKey,
    outward_only: bool,
    cache: &mut CaveVisibilityCache,
    chunks: &mut Query<&mut Visibility, With<ChunkRenderInstance>>,
) -> CaveVisibilityWork {
    let generation = stream.connectivity_generation();
    // A superset left by removals keeps updating until a bounded rebuild makes it exact.
    if cache.camera == Some(camera_key)
        && cache.graph_generation == Some(generation)
        && cache.scratch.built_outward_only() == outward_only
        && cache.scratch.is_exact()
        && cache.initialized
    {
        return CaveVisibilityWork::default();
    }

    let rebuilt = stream.update_cave_visible_sub_chunks(
        camera_key,
        &mut cache.rebuild,
        &mut cache.scratch,
        &mut cache.visible,
        &mut cache.next_visible,
    );
    cache.camera = Some(camera_key);
    cache.graph_generation = Some(generation);
    cache.publish(rebuilt, |entity, visible| {
        let Ok(mut visibility) = chunks.get_mut(entity) else {
            return;
        };
        let desired = if visible {
            Visibility::Inherited
        } else {
            Visibility::Hidden
        };
        if *visibility != desired {
            *visibility = desired;
        }
    });
    cache.scratch.work()
}

pub fn apply_added_chunk_visibility(
    add: On<Add<ChunkRenderInstance>>,
    mut cache: ResMut<CaveVisibilityCache>,
    mut chunks: Query<(&ChunkRenderInstance, &mut Visibility)>,
) {
    let Ok((instance, mut visibility)) = chunks.get_mut(add.entity) else {
        return;
    };
    let key = instance.key();
    let is_visible = cache.is_visible(key);
    *visibility = if is_visible {
        Visibility::Inherited
    } else {
        Visibility::Hidden
    };
    if cache.rendered.insert(key, add.entity).is_none() && is_visible {
        cache.visible_rendered += 1;
    }
}

pub fn remove_chunk_visibility(
    remove: On<Remove<ChunkRenderInstance>>,
    mut cache: ResMut<CaveVisibilityCache>,
    chunks: Query<&ChunkRenderInstance>,
) {
    let Ok(instance) = chunks.get(remove.entity) else {
        return;
    };
    let key = instance.key();
    // A replacement entity at the same key may already own the slot.
    if cache.rendered.get(&key) == Some(&remove.entity)
        && cache.rendered.remove(&key).is_some()
        && cache.is_visible(key)
    {
        cache.visible_rendered = cache.visible_rendered.saturating_sub(1);
    }
}

#[cfg(test)]
mod tests;

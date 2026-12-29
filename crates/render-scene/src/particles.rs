use bevy::{
    prelude::{Deref, DerefMut, GlobalTransform, Projection, Resource},
    render::extract_resource::ExtractResource,
};
use particles::{
    AtlasPatch, DrawLists, ParticleBlend, ParticleInstance, ParticleSystem, ParticleView,
    ParticleWorld,
};
use std::sync::Arc;

use crate::CameraPositionRemainder;

/// The particle simulation as a Bevy resource.
#[derive(Resource, Default, Deref, DerefMut)]
pub struct ParticleSimulation(pub ParticleSystem);

/// The frame's particle draw data, extracted to the render world each frame.
#[derive(Resource, ExtractResource, Clone, Default)]
#[extract_app(bevy::render::RenderApp)]
pub struct ParticleGpuFrame {
    pub base: Option<Arc<[u8]>>,
    /// Physical dimension of the current atlas, including its dynamic tile rows.
    pub atlas_side: u32,
    pub patch_seq: u64,
    pub patches: Arc<[AtlasPatch]>,
    pub opaque: Arc<[ParticleInstance]>,
    pub blend: Arc<[ParticleInstance]>,
    /// Additive instances, then those of each `custom_blends` run.
    pub add: Arc<[ParticleInstance]>,
    /// Pack-chosen blend modes and how many instances at the end of `add` each one draws.
    pub custom_blends: Arc<[(ParticleBlend, u32)]>,
    /// Drawable particles hidden by the current cave graph this frame.
    pub cave_hidden: usize,
    /// Producer-owned publication storage; extracted clones start with empty caches.
    pub output_buffers: [render_model::FrameBuffers<ParticleInstance>; 3],
}

impl ParticleGpuFrame {
    /// Retire the last draw once when particles are disabled, preserving atlas identity
    /// and patch sequence for the next enabled frame.
    #[must_use]
    pub fn clear_instances(&mut self) -> bool {
        self.set_lists(&DrawLists::default())
    }

    #[must_use]
    pub fn instance_count(&self) -> usize {
        self.opaque.len() + self.blend.len() + self.add.len()
    }

    /// How many leading instances of `add` blend additively.
    #[must_use]
    pub fn additive_count(&self) -> usize {
        let custom: usize = self.custom_blends.iter().map(|run| run.1 as usize).sum();
        self.add.len().saturating_sub(custom)
    }

    /// Publishes the current camera-sorted instance lists for extraction, keeping each
    /// published list whose bytes are unchanged; returns whether anything changed.
    fn set_lists(&mut self, lists: &DrawLists) -> bool {
        let mut changed = self.cave_hidden != lists.cave_hidden;
        self.cave_hidden = lists.cave_hidden;
        if *self.custom_blends != *lists.custom_blends {
            self.custom_blends = lists.custom_blends.as_slice().into();
            changed = true;
        }
        changed |= republish(&mut self.blend, &lists.blend, &mut self.output_buffers[1]);
        changed |= republish(&mut self.add, &lists.add, &mut self.output_buffers[2]);
        changed |= republish(&mut self.opaque, &lists.opaque, &mut self.output_buffers[0]);
        changed
    }
}

/// Replaces `published` with `list` unless their bytes are identical, so an unchanged list keeps
/// its allocation; bytewise equality also distinguishes `-0.0` and NaN payloads from `0.0`.
fn republish(
    published: &mut Arc<[ParticleInstance]>,
    list: &[ParticleInstance],
    buffers: &mut render_model::FrameBuffers<ParticleInstance>,
) -> bool {
    if bytemuck::cast_slice::<_, u8>(published) == bytemuck::cast_slice::<_, u8>(list) {
        buffers.trim_for_len(list.len());
        return false;
    }
    *published = buffers.publish_with(list, |_| {});
    true
}

/// Camera frustum basis from a Bevy camera transform, its position remainder and projection.
#[must_use]
pub fn particle_view(
    transform: &GlobalTransform,
    remainder: CameraPositionRemainder,
    projection: &Projection,
) -> ParticleView {
    let (right, up, forward) = (transform.right(), transform.up(), transform.forward());
    let half_diagonal = match projection {
        Projection::Perspective(perspective) => {
            let half_height = (perspective.fov * 0.5).tan();
            let half_width = half_height * perspective.aspect_ratio;
            half_width.hypot(half_height).atan()
        }
        _ => std::f32::consts::FRAC_PI_2,
    };
    ParticleView {
        position: remainder.exact(transform.translation()).to_array(),
        right: right.to_array(),
        up: up.to_array(),
        forward: forward.to_array(),
        half_diagonal,
    }
}

/// Ticks the simulation and refreshes draw data, using the caller's conservative
/// world-box visibility test only for instance building; call once per frame. Returns whether
/// `frame` changed, so callers can mark it for extraction only then.
#[must_use]
pub fn update_particle_frame(
    system: &mut ParticleSystem,
    frame: &mut ParticleGpuFrame,
    dt: f32,
    view: &ParticleView,
    world: &dyn ParticleWorld,
    hides_box: impl FnMut([f32; 3], [f32; 3]) -> bool,
) -> bool {
    system.set_camera(view.position.map(|value| value as f32));
    system.tick(dt, world);
    let lists = {
        // Profiler-only: an enabled span formats its fields for the log on every frame.
        #[cfg(feature = "tracy")]
        let span = bevy::log::info_span!(
            "particle.instance_build",
            cave_hidden = bevy::log::tracing::field::Empty,
            submitted = bevy::log::tracing::field::Empty,
            light_lookups = bevy::log::tracing::field::Empty,
            light_cache_hits = bevy::log::tracing::field::Empty,
        );
        #[cfg(feature = "tracy")]
        let _zone = span.enter();
        let lists = system.build_draw_reusing_with_visibility(view, world, hides_box);
        #[cfg(feature = "tracy")]
        {
            span.record("cave_hidden", lists.cave_hidden);
            span.record("light_lookups", lists.light_lookups);
            span.record("light_cache_hits", lists.light_cache_hits);
            span.record(
                "submitted",
                lists.opaque.len() + lists.blend.len() + lists.add.len(),
            );
        }
        lists
    };
    let mut changed = frame.set_lists(lists);
    let base = system.atlas_base();
    if frame
        .base
        .as_ref()
        .is_none_or(|old| !Arc::ptr_eq(old, &base))
    {
        frame.base = Some(base);
        frame.atlas_side = system.atlas().side();
        frame.patch_seq = 0;
        frame.patches = Arc::default();
        changed = true;
    }
    let seq = system.atlas().patch_seq();
    if seq != frame.patch_seq {
        frame.patches = system.atlas().patches().into();
        frame.patch_seq = seq;
        changed = true;
    }
    changed
}

#[cfg(test)]
mod tests;

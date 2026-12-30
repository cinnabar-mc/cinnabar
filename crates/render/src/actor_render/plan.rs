//! Span inputs not already retained in the projected frame.
use std::{ops::Range, sync::Arc};

use super::{ActorGpuInstance, ActorRenderFrame, bones::BoneFrame};
use render_model::{ActorArtworkPageId, ActorDrawManifestEntry};

#[derive(Default)]
pub(super) struct Inputs {
    pages: Arc<[ActorArtworkPageId]>,
    rasters: Arc<[render_api::render_state::RenderState]>,
    hidden: Arc<[u64]>,
    prefix: Option<u32>,
}

impl From<&ActorRenderFrame> for Inputs {
    fn from(frame: &ActorRenderFrame) -> Self {
        Self {
            pages: frame.instance_pages.clone(),
            rasters: frame.rig.rasters.clone(),
            hidden: frame.mask_only_runtime_ids.clone(),
            prefix: frame.main_pass_instance_count,
        }
    }
}

impl Inputs {
    /// The caller checks geometry revision. Coupled dissolve layers additionally group by pose.
    pub(super) fn matches(
        &self,
        frame: &ActorRenderFrame,
        instances: &Arc<[ActorGpuInstance]>,
        manifest: &Arc<[ActorDrawManifestEntry]>,
        next: &BoneFrame,
    ) -> bool {
        self.prefix == frame.main_pass_instance_count
            && self.pages == frame.instance_pages
            && self.hidden == frame.mask_only_runtime_ids
            && self.rasters == frame.rig.rasters
            && instances.len() == next.instances.len()
            && ((Arc::ptr_eq(instances, &next.instances) && Arc::ptr_eq(manifest, &next.manifest))
                || instances
                    .iter()
                    .zip(next.instances.iter())
                    .zip(manifest.iter().zip(next.manifest.iter()))
                    .all(|((a, b), (old, new))| {
                        let (x, y) = (old.identity, new.identity);
                        a.geometry_id == b.geometry_id
                            && a.material == b.material
                            && a.raster == b.raster
                            && x.layer == y.layer
                            && x.runtime_id == y.runtime_id
                            && x.session_id == y.session_id
                            && x.dimension == y.dimension
                            && x.spawn_revision == y.spawn_revision
                            && (!super::dissolve::coupled(b.material) || x == y)
                    }))
    }
}

/// Restores every fraction when leaving the shared clock, including records the last
/// publication reused without writing. An unused tail is overwritten on growth.
pub(super) fn instance_writes(
    out: &mut Vec<Range<usize>>,
    old: &Arc<[ActorGpuInstance]>,
    new: &Arc<[ActorGpuInstance]>,
    reset: bool,
    previous: Option<f32>,
    tick: Option<f32>,
) {
    out.clear();
    if reset || (previous.is_some() && tick.is_none()) {
        out.push(0..new.len());
    } else if !Arc::ptr_eq(old, new) {
        changed_runs(out, old, new, tick.is_some());
    }
}

/// Appends adjacent byte-different records as one write, ignoring only the overridden word.
fn changed_runs(
    out: &mut Vec<Range<usize>>,
    old: &[ActorGpuInstance],
    new: &[ActorGpuInstance],
    shared: bool,
) {
    let mut start = None;
    for (i, instance) in new.iter().enumerate() {
        if old.get(i).is_none_or(|prev| {
            let a = bytemuck::bytes_of(prev);
            let b = bytemuck::bytes_of(instance);
            if !shared {
                return a != b;
            }
            const TICK: usize = std::mem::offset_of!(ActorGpuInstance, partial_tick);
            const AFTER: usize = TICK + size_of::<f32>();
            a[..TICK] != b[..TICK] || a[AFTER..] != b[AFTER..]
        }) {
            start.get_or_insert(i);
        } else if let Some(first) = start.take() {
            out.push(first..i);
        }
    }
    if let Some(first) = start {
        out.push(first..new.len());
    }
}

#[test]
fn instance_writes_follow_changed_runs_and_ignore_retired_tail() {
    let old = [ActorGpuInstance::default(); 6];
    let mut next = old;
    for index in [1, 2, 4] {
        next[index].texture_layer = 1;
    }
    let mut writes = Vec::new();
    changed_runs(&mut writes, &old, &next, false);
    assert_eq!(writes, [1..3, 4..5]);
    writes.clear();
    changed_runs(&mut writes, &old, &old[..3], false);
    assert!(writes.is_empty());
    changed_runs(&mut writes, &old[..3], &old, false);
    assert_eq!(writes.as_slice(), std::slice::from_ref(&(3..6)));
}

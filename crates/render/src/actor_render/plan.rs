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
    coupled: bool,
}

impl Inputs {
    /// Only routed dissolve groups depend on pose stamps beyond the validated slot keys.
    pub(super) fn new(frame: &ActorRenderFrame, prepared: &BoneFrame) -> Self {
        Self {
            pages: frame.instance_pages.clone(),
            rasters: frame.rig.rasters.clone(),
            hidden: frame.mask_only_runtime_ids.clone(),
            prefix: frame.main_pass_instance_count,
            coupled: prepared
                .instances
                .iter()
                .any(|instance| super::dissolve::coupled(instance.material)),
        }
    }

    /// The caller checks geometry revision. Coupled dissolve layers additionally group by pose.
    pub(super) fn matches(
        &self,
        frame: &ActorRenderFrame,
        instances: &Arc<[ActorGpuInstance]>,
        manifest: &Arc<[ActorDrawManifestEntry]>,
        next: &BoneFrame,
        writes: &[Range<usize>],
    ) -> bool {
        self.prefix == frame.main_pass_instance_count
            && self.pages == frame.instance_pages
            && self.hidden == frame.mask_only_runtime_ids
            && self.rasters == frame.rig.rasters
            && instances.len() == next.instances.len()
            && if (next.stable_owners && !self.coupled) || Arc::ptr_eq(manifest, &next.manifest) {
                // A skipped record can differ only in its interpolation fraction.
                writes.iter().all(|run| {
                    run.clone().all(|i| {
                        let (a, b) = (&instances[i], &next.instances[i]);
                        a.geometry_id == b.geometry_id
                            && a.material == b.material
                            && a.raster == b.raster
                    })
                })
            } else {
                instances
                    .iter()
                    .zip(next.instances.iter())
                    .zip(manifest.iter().zip(next.manifest.iter()))
                    .all(|((a, b), (old, new))| {
                        let (x, y) = (old.identity, new.identity);
                        a.geometry_id == b.geometry_id
                            && a.material == b.material
                            && a.raster == b.raster
                            && old.rig == new.rig
                            && x.layer == y.layer
                            && x.runtime_id == y.runtime_id
                            && x.session_id == y.session_id
                            && x.dimension == y.dimension
                            && x.spawn_revision == y.spawn_revision
                            && (!super::dissolve::coupled(b.material) || x == y)
                    })
            }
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
    } else if !Arc::ptr_eq(old, new) || previous.map(f32::to_bits) != tick.map(f32::to_bits) {
        changed_runs(out, old, new, previous, tick);
    }
}

/// Appends adjacent byte-different records as one write, ignoring only the overridden word.
fn changed_runs(
    out: &mut Vec<Range<usize>>,
    old: &[ActorGpuInstance],
    new: &[ActorGpuInstance],
    previous: Option<f32>,
    tick: Option<f32>,
) {
    let mut start = None;
    for (i, instance) in new.iter().enumerate() {
        if old.get(i).is_none_or(|prev| {
            let a = bytemuck::bytes_of(prev);
            let b = bytemuck::bytes_of(instance);
            let Some(shared) = tick else {
                return a != b;
            };
            let was_local = previous.is_some_and(|t| t.to_bits() != prev.partial_tick.to_bits());
            let local = shared.to_bits() != instance.partial_tick.to_bits();
            if was_local != local {
                return true;
            }
            if local {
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

/// Marks native exceptions in the redundant endpoint base, leaving CPU receipts and pack
/// inputs exact. Only dirty runs need encoding. Both endpoints use the same resident slot.
pub(super) fn encode_mixed<'a>(
    scratch: &'a mut Vec<ActorGpuInstance>,
    instances: &[ActorGpuInstance],
    writes: &[Range<usize>],
    tick: f32,
) -> &'a [ActorGpuInstance] {
    let high = writes.last().map_or(0, |run| run.end);
    if scratch.len() < high {
        scratch.resize(high, ActorGpuInstance::default());
    }
    for run in writes {
        let output = &mut scratch[run.clone()];
        output.copy_from_slice(&instances[run.clone()]);
        for instance in output {
            if instance.previous_bone_base == instance.current_bone_base
                && instance.partial_tick.to_bits() != tick.to_bits()
            {
                instance.previous_bone_base = u32::MAX;
            }
        }
    }
    scratch
}

#[test]
fn mixed_encoding_preserves_distinct_endpoint_offsets() {
    let instance = ActorGpuInstance {
        previous_bone_base: 3,
        current_bone_base: 7,
        partial_tick: 0.25,
        ..Default::default()
    };
    let mut scratch = Vec::new();
    let writes = 0..1;
    let encoded = encode_mixed(
        &mut scratch,
        &[instance],
        std::slice::from_ref(&writes),
        1.0,
    );
    assert_eq!(encoded[0].previous_bone_base, 3);
    assert_eq!(encoded[0].current_bone_base, 7);
}

#[test]
fn instance_writes_follow_changed_runs_and_ignore_retired_tail() {
    let old = [ActorGpuInstance::default(); 6];
    let mut next = old;
    for index in [1, 2, 4] {
        next[index].texture_layer = 1;
    }
    let mut writes = Vec::new();
    changed_runs(&mut writes, &old, &next, None, None);
    assert_eq!(writes, [1..3, 4..5]);
    writes.clear();
    changed_runs(&mut writes, &old, &old[..3], None, None);
    assert!(writes.is_empty());
    changed_runs(&mut writes, &old[..3], &old, None, None);
    assert_eq!(writes.as_slice(), std::slice::from_ref(&(3..6)));
}

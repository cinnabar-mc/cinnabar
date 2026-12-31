//! Reuse the last draw layout and its immutable poses across transform-only frames.

use super::*;

impl BuildScratch {
    /// Rechecks culling and page selection in identity order, keeping each sort while its keys match.
    pub(super) fn order_submissions(
        &mut self,
        submissions: impl IntoIterator<Item = (ActorRigSubmission, Option<ActorArtworkLocation>)>,
        view: Option<ActorCullView>,
        page_of: impl Fn(&ActorRenderIdentity, Option<ActorArtworkLocation>) -> ActorArtworkPageId,
        rejects: &mut ActorRigRejects,
    ) {
        for (submission, location) in submissions {
            self.submissions.push(submission);
            self.locations.push(location);
        }
        let ordered = &self.submissions;
        let identity = |index: u32| ordered[index as usize].input.identity;
        let layer = |index: u32| {
            let id = identity(index);
            (id.session_id, id.dimension, id.runtime_id, id.layer)
        };
        // Duplicate layers always take the full sort, since a different revision can win.
        let keys = &mut self.layer_keys;
        if keys.len() != ordered.len() || keys.iter().any(|&(key, index)| layer(index) != key) {
            keys.clear();
            keys.extend((0..ordered.len() as u32).map(|index| (layer(index), index)));
            // The newest identity wins. Equal identities keep the first submission.
            keys.sort_unstable_by(|a, b| {
                a.0.cmp(&b.0)
                    .then_with(|| identity(b.1).cmp(&identity(a.1)))
                    .then(a.1.cmp(&b.1))
            });
            keys.dedup_by_key(|key| key.0);
        }
        self.order.clear();
        self.order.extend(keys.iter().map(|key| key.1));
        if keys.len() != ordered.len() {
            keys.clear();
        }
        admission::admit_whole_actors(&mut self.order, ordered, view, rejects);
        self.candidates.clear();
        let mut count = 0;
        self.candidates
            .extend(self.order.iter().enumerate().map(|(rank, &index)| {
                let submission = &ordered[index as usize];
                let drawable = eligibility::validate_input(submission)
                    .map_err(|error| error.count(rejects))
                    .is_ok_and(|()| actor_rig_submission_is_visible(submission, view));
                count += usize::from(drawable);
                let id = submission.input.identity;
                drawable.then_some(DrawKey {
                    after_untested: !submission.material.draws_untested(),
                    layer: id.layer,
                    page: page_of(&id, self.locations[index as usize]),
                    rig: submission.input.rig,
                    rank: rank as u32,
                    index,
                })
            }));
        if self.draw_order.len() != count
            || self
                .draw_order
                .iter()
                .any(|draw| self.candidates.get(draw.rank as usize) != Some(&Some(*draw)))
        {
            self.draw_order.clear();
            self.draw_order
                .extend(self.candidates.iter().flatten().copied());
            self.draw_order.sort_unstable();
        }
    }

    /// A stable layout lets a changed pose replace just its own matrices. On a mismatch or
    /// invalid bone the caller rebuilds both arenas and counts rejections before publication.
    pub(super) fn refresh_poses(
        &mut self,
        catalog: &GeometryCatalog,
        last: &mut ActorRigRenderFrame,
    ) -> bool {
        if !Arc::ptr_eq(&last.geometry_spans, &catalog.published_spans)
            || self.draw_order.len() != last.manifest.len()
        {
            return false;
        }
        let mut previous_changed = false;
        let mut current_changed = false;
        for (i, draw) in self.draw_order.iter().enumerate() {
            let submission = &self.submissions[draw.index as usize];
            let input = &submission.input;
            let entry = &last.manifest[i];
            let instance = &last.instances[i];
            if entry.rig != input.rig
                || entry.route != submission.route
                || entry.reset_generation != input.reset_generation
                || last.rasters[instance.raster as usize] != submission.material.raster()
            {
                return false;
            }
            let [previous, current] = &mut self.poses[i];
            let update_previous = !same_pose(previous, &input.previous_bones);
            let update_current = !same_pose(current, &input.current_bones);
            if !update_previous && !update_current {
                continue;
            }
            let count = entry.bone_count as usize;
            if input.previous_bones.len() != count || input.current_bones.len() != count {
                return false;
            }
            // The same catalog, route and rig name the already admitted geometry and pivots.
            let Some(id) = eligibility::geometry_id(submission) else {
                return false;
            };
            let pivots = &catalog.geometries[&id].bone_pivots;
            let start = entry.previous_bone_base as usize;
            let before = &mut self.previous_bones[start..start + count];
            if update_previous {
                if !bone_arena::replace_pose_matrices(before, &input.previous_bones, pivots) {
                    return false;
                }
                *previous = Arc::clone(&input.previous_bones);
                previous_changed = true;
            }
            if update_current {
                let start = entry.current_bone_base as usize;
                let after = &mut self.current_bones[start..start + count];
                if Arc::ptr_eq(previous, &input.current_bones) {
                    after.copy_from_slice(before);
                } else if !bone_arena::replace_pose_matrices(after, &input.current_bones, pivots) {
                    return false;
                }
                *current = Arc::clone(&input.current_bones);
                current_changed = true;
            }
        }
        if previous_changed {
            last.previous_bones = Arc::from(self.previous_bones.as_slice());
        }
        if current_changed {
            last.current_bones = Arc::from(self.current_bones.as_slice());
        }
        true
    }

    /// Keeps exact receipt identities even when movement advances independently of both poses.
    pub(super) fn refresh_instances(
        &mut self,
        published: &mut ActorRigRenderFrame,
        partial_tick: f32,
    ) {
        let mut changed = false;
        for (i, draw) in self.draw_order.iter().enumerate() {
            let index = draw.index as usize;
            let submission = &self.submissions[index];
            let location = self.locations[index];
            self.instance_locations.push(location);
            self.instances[i].refresh(submission, location, partial_tick);
            let entry = &mut self.manifest[i];
            if entry.identity != submission.input.identity
                || entry.completed_tick != submission.input.completed_tick
            {
                changed = true;
                entry.identity = submission.input.identity;
                entry.completed_tick = submission.input.completed_tick;
            }
        }
        if changed {
            published.manifest = Arc::from(self.manifest.as_slice());
        }
    }

    /// Only byte-identical GPU records can share a publication, including signed zero.
    pub(super) fn publish_instances(&mut self, published: &mut ActorRigRenderFrame) {
        if bytemuck::cast_slice::<_, u8>(&self.instances)
            != bytemuck::cast_slice::<_, u8>(&published.instances)
        {
            published.instances = self.buffers.publish_with(&self.instances, |_| {});
        } else {
            self.buffers.trim_for_len(self.instances.len());
        }
    }
}

/// Retains an equal resampled endpoint so subsequent frames need only a pointer check.
fn same_pose(held: &mut Arc<[RenderBoneTransform]>, next: &Arc<[RenderBoneTransform]>) -> bool {
    if Arc::ptr_eq(held, next) {
        return true;
    }
    if bytemuck::cast_slice::<_, u8>(held.as_ref()) != bytemuck::cast_slice::<_, u8>(next.as_ref())
    {
        return false;
    }
    *held = Arc::clone(next);
    true
}

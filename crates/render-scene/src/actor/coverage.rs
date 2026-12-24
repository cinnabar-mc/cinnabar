//! Final instance partition after model/page/layer ordering, with one dense main-pass prefix.
use super::*;

impl ActorRenderScene {
    /// Marks coverage-only actors after rig publication, preserving every payload correspondence.
    /// Bone addresses and relative layer order stay unchanged; final instance indices are reassigned.
    pub fn set_mask_only(&mut self, runtime_ids: Vec<u64>) -> &ActorRenderFrame {
        self.set_mask_only_except(runtime_ids, &[])
    }

    /// Records the actors riding an actor with a closing depth-only layer.
    pub fn set_closing_mask_riders(&mut self, runtime_ids: Vec<u64>) -> &ActorRenderFrame {
        self.frame.closing_mask_riders = runtime_ids.into();
        &self.frame
    }

    /// Keeps explicitly independent runtime/layer pairs in the main pass when their owner is masked.
    pub fn set_mask_only_except(
        &mut self,
        runtime_ids: Vec<u64>,
        independent: &[(u64, u8)],
    ) -> &ActorRenderFrame {
        let frame = &mut self.frame;
        frame.main_pass_instance_count = None;
        frame.mask_only_runtime_ids = runtime_ids.into();
        let hand_layer = |index: usize| {
            frame.rig.manifest[index].identity.runtime_id
                == render_model::hand::HAND_LAYER_RUNTIME_ID
        };
        if frame.mask_only_runtime_ids.is_empty() && !(0..frame.rig.manifest.len()).any(hand_layer)
        {
            return frame;
        }
        // The hand's layers come last, after every actor a pass may still select.
        let mask_only = |index: usize| {
            let identity = frame.rig.manifest[index].identity;
            if hand_layer(index) {
                2
            } else {
                u8::from(
                    frame.mask_only_runtime_ids.contains(&identity.runtime_id)
                        && !independent.contains(&(identity.runtime_id, identity.layer)),
                )
            }
        };
        let main_count = Some(
            (0..frame.rig.instances.len())
                .filter(|&index| mask_only(index) == 0)
                .count() as u32,
        );
        let mut order: Vec<_> = (0..frame.rig.instances.len()).collect();
        order.sort_by_key(|index| mask_only(*index));
        frame.main_pass_instance_count = main_count;
        if order.iter().copied().eq(0..order.len()) {
            return frame;
        }
        frame.rig.instances = order
            .iter()
            .map(|index| frame.rig.instances[*index])
            .collect();
        frame.rig.manifest = order
            .iter()
            .enumerate()
            .map(|(new_index, old_index)| {
                let mut entry = frame.rig.manifest[*old_index].clone();
                entry.instance_index = new_index as u32;
                entry
            })
            .collect();
        frame.instances = order
            .iter()
            .map(|index| frame.instances[*index].clone())
            .collect();
        frame.instance_pages = order
            .iter()
            .map(|index| frame.instance_pages[*index])
            .collect();
        frame.instance_revision = frame.instance_revision.wrapping_add(1);
        frame
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Three one-bone instances of `actors`, each a (runtime id, layer) pair.
    fn scene_of(actors: [(u64, u8); 3]) -> ActorRenderScene {
        let mut scene = ActorRenderScene::default();
        let identity = render_model::ActorRenderIdentity {
            session_id: 1,
            dimension: 0,
            runtime_id: 7,
            spawn_revision: std::num::NonZeroU64::MIN,
            ingress_sequence: 1,
            source_tick: Some(1),
            movement_revision: 1,
            pose_generation: render_api::PoseGeneration::new(1),
            layer: 0,
        };
        scene.frame.rig.manifest = actors
            .into_iter()
            .enumerate()
            .map(
                |(index, (runtime_id, layer))| render_model::ActorDrawManifestEntry {
                    identity: render_model::ActorRenderIdentity {
                        runtime_id,
                        layer,
                        ..identity
                    },
                    rig: render_model::EntityRigId(0),
                    completed_tick: 1,
                    reset_generation: 1,
                    route: render_model::ActorRigRoute::Compiled,
                    instance_index: index as u32,
                    previous_bone_base: index as u32,
                    current_bone_base: index as u32,
                    bone_count: 1,
                },
            )
            .collect();
        scene.frame.rig.instances = (0..3)
            .map(|index| render_model::ActorGpuInstance {
                texture_layer: index,
                ..Default::default()
            })
            .collect();
        scene.frame.instances = (0..3)
            .map(|index| ActorRenderInstance {
                runtime_id: 7,
                position: [index as f32, 0.0, 0.0],
                pitch_radians: 0.0,
                yaw_radians: 0.0,
                head_yaw_radians: 0.0,
                skin_layer: index,
            })
            .collect();
        scene.frame.instance_pages = Arc::from([0, 1, 2]);
        scene
    }

    #[test]
    fn coverage_partitions_owner_layers_after_its_independent_companion() {
        let companion = render_model::hats::ACTOR_LAYER_HAT + 2;
        let mut scene = scene_of([(7, 0), (7, companion), (7, 3)]);
        let frame = scene.set_mask_only_except(vec![7], &[(7, companion)]);
        assert_eq!(frame.main_pass_instance_count, Some(1));
        assert_eq!(frame.rig.manifest[0].identity.layer, companion);
        assert_eq!(frame.rig.instances[0].texture_layer, 1);
        assert_eq!(frame.instances[0].skin_layer, 1);
        assert_eq!(frame.instance_pages[0], 1);
        for (index, entry) in frame.rig.manifest.iter().enumerate() {
            assert_eq!(entry.instance_index, index as u32);
        }
    }

    /// The first-person hand's layers never join the world's draws, with or without
    /// coverage-only actors, and stay last so those keep their place.
    #[test]
    fn hand_layers_follow_every_actor() {
        let hand = render_model::hand::HAND_LAYER_RUNTIME_ID;
        for hidden in [vec![], vec![8]] {
            let mut scene = scene_of([(hand, 0), (8, 0), (7, 0)]);
            let main = 2 - hidden.len() as u32;
            let frame = scene.set_mask_only(hidden);
            assert_eq!(frame.main_pass_instance_count, Some(main));
            assert_eq!(frame.rig.manifest[2].identity.runtime_id, hand);
            assert_eq!(frame.instance_pages[2], 0);
            assert_eq!(frame.rig.manifest[main as usize - 1].identity.runtime_id, 7);
        }
    }
}

//! An actor posed for a menu portrait, apart from the pose the world draws.

use super::*;

/// A body and its controller layers evaluated for a portrait.
#[derive(Clone, Debug)]
pub struct ActorPortraitPose {
    /// The rig's own geometry, which layers without a pose draw.
    pub pose: Vec<BoneTransform>,
    pub render: Vec<RenderTextureLayer>,
}

impl ActorAnimationStore {
    /// Evaluates `actor`'s completed tick in a menu, facing forward and standing still. Advances
    /// no clock and stores nothing, so the world pose is unaffected.
    pub fn portrait_pose(&self, actor: &dyn AnimatedActor) -> Option<ActorPortraitPose> {
        let lifetime = self.runtime_to_lifetime.get(&actor.runtime_id())?;
        if lifetime.spawn_revision != actor.spawn_revision() {
            return None;
        }
        let state = self.rigs.get(lifetime).filter(|state| state.initialized)?;
        let (assets, layout) = if state.pack {
            let pack = self.pack.as_ref()?;
            (pack.assets.as_ref(), pack.layout.as_ref())
        } else {
            (self.assets.as_deref()?, self.layout.as_ref())
        };
        let context = ActorTickContext {
            is_local_first_person: false,
            is_in_ui: true,
            is_portrait: true,
            ..state.query_context.clone()
        };
        let mut world_left = MAX_MOLANG_OPS_PER_WORLD_TICK;
        let mut budget = EvalBudget {
            actor_left: molang_tick_budget(assets, state.rig_binding),
            world_left: &mut world_left,
            work_left: MAX_RUNTIME_POSE_WORK_PER_ACTOR_TICK,
            used: 0,
            stack: OperandStack::lease(),
            static_draw: None,
        };
        let evaluated = evaluate_state(
            assets,
            layout,
            state,
            actor,
            &context,
            self.completed_tick,
            &mut budget,
            EvaluationPass::Replay,
            None,
            hud::Output::Full,
            &mut Default::default(),
        )
        .ok()?;
        Some(ActorPortraitPose {
            pose: evaluated.pose,
            // Without a fresh selection the completed tick's layers still name the artwork.
            render: evaluated.render.unwrap_or_else(|| state.render.clone()),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Portraits also drop the walk that the first-person hand keeps.
    #[test]
    fn portrait_input_stands_the_actor_still() {
        let walking = ActorTickInput {
            head_yaw: 80.0,
            body_yaw: 30.0,
            pitch: 20.0,
            distance_moved: 4.0,
            move_speed: 1.0,
            ..Default::default()
        };
        let portrait = walking.evaluated_in(&ActorTickContext {
            is_portrait: true,
            ..Default::default()
        });
        assert_eq!(
            [
                portrait.head_yaw,
                portrait.body_yaw,
                portrait.pitch,
                portrait.distance_moved,
                portrait.move_speed,
            ],
            [0.0; 5]
        );
        let world = walking.evaluated_in(&ActorTickContext::default());
        assert_eq!((world.head_yaw, world.move_speed), (80.0, 1.0));
    }
}

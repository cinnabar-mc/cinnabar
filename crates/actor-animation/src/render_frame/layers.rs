//! Bounded read-only sampling of an actor's rendered layers and owner properties.
use super::*;

#[derive(Clone, Copy, PartialEq)]
pub(super) enum Request {
    Layers,
    /// Java supplies both the body and its persona. Only controller output is consumed.
    Java,
    HeldJava,
    Visibility,
    Remote(u64),
    /// Samples now and keeps the result for the frames this actor skips.
    Paced(Option<u64>),
    /// A due player whose last exact sample was independent of the frame clock.
    Idle(u64),
    /// Reuses this tick's last sample, or its completed layers, without evaluating.
    Held,
}

impl ActorAnimationStore {
    /// Samples layers and owner equipment scale without committing animation state.
    /// Exhausted evaluations retain the completed tick's outputs under the shared budget.
    pub fn render_layers(
        &self,
        actor: &dyn AnimatedActor,
        partial_tick: f32,
        camera_rotation: [f32; 2],
        camera_position: [f32; 3],
        remaining_ops: &mut usize,
        sample_skin: bool,
    ) -> Option<ActorRenderLayers<'_>> {
        self.render_layers_reusing(
            actor,
            partial_tick,
            camera_rotation,
            camera_position,
            remaining_ops,
            sample_skin,
            Request::Layers,
            &mut Vec::new(),
        )
    }

    /// Reuses the consumer's layer allocation for both evaluated and retained frame samples.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn render_layers_reusing(
        &self,
        actor: &dyn AnimatedActor,
        partial_tick: f32,
        camera_rotation: [f32; 2],
        camera_position: [f32; 3],
        remaining_ops: &mut usize,
        sample_skin: bool,
        request: Request,
        render: &mut Vec<RenderTextureLayer>,
    ) -> Option<ActorRenderLayers<'_>> {
        self.sample_layers(
            actor,
            partial_tick,
            camera_rotation,
            camera_position,
            remaining_ops,
            sample_skin,
            request,
            Some(render),
        )
        .map(SharedRenderLayers::unwrap_or_clone)
    }

    /// Frame consumers share the cache allocation. A solo consumer can supply its own scratch.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn sample_layers(
        &self,
        actor: &dyn AnimatedActor,
        partial_tick: f32,
        camera_rotation: [f32; 2],
        camera_position: [f32; 3],
        remaining_ops: &mut usize,
        sample_skin: bool,
        request: Request,
        mut render: Option<&mut Vec<RenderTextureLayer>>,
    ) -> Option<SharedRenderLayers<'_>> {
        let lifetime = self.runtime_to_lifetime.get(&actor.runtime_id())?;
        let state = self.rigs.get(lifetime)?;
        if lifetime.spawn_revision != actor.spawn_revision() {
            return None;
        }
        let completed = || {
            SharedRenderLayers(SharedSample::Inline(ActorRenderLayers {
                render: Cow::Borrowed(state.render.as_slice()),
                visibility: state.visibility,
                skin: Cow::Borrowed(state.skin.layers.as_slice()),
                held_item_scale: state.held_item_scale,
                head_rotation: state.head_rotation,
            }))
        };
        let fallback = || {
            self.frame_fallbacks
                .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            completed()
        };
        let Some(frame) = state.render_frame.as_ref().filter(|_| !state.reset_pending) else {
            return Some(completed());
        };
        if matches!(request, Request::Held | Request::HeldJava) {
            let cache = frame.cache.lock().unwrap();
            if let Some(held) = cache
                .retained
                .as_ref()
                .and_then(|sample| sample.held(request == Request::HeldJava))
            {
                return Some(SharedRenderLayers(SharedSample::Owned(held)));
            }
            return Some(completed());
        }
        let paced = matches!(
            request,
            Request::Paced(_) | Request::Idle(_) | Request::Java
        );
        let samples = (partial_tick > 0.0
            || (actor.shows_fire() && actor.shows_damage())
            || state.may_sample_camera
            || state.samples_worn_setup(&frame.motion.context)
            || state.samples_swing_poses
            || frame.needs_swell_sampling(actor)
            || frame.needs_rotation_sampling()
            || frame.needs_walk_sampling()
            || frame.samples_local_walk(state))
            && (!state.culled
                || state.may_sample_camera
                || state.held_item_scale.is_some()
                || state.visibility.hide_held_items.is_some()
                || frame.samples_rig_scale(actor));
        if !samples {
            if paced {
                // A due draw at the tick endpoint supersedes the previous slot's sample.
                frame.cache.lock().unwrap().retained = None;
            }
            return Some(completed());
        }
        if *remaining_ops == 0 {
            if paced {
                frame.cache.lock().unwrap().paced = None;
            }
            return Some(fallback());
        }
        let view = query::FrameInputs {
            alpha: partial_tick,
            camera_rotation,
            camera_position,
        };
        let life_tick = self.completed_tick.saturating_sub(state.lifetime_epoch);
        // The idle shortcut excludes local, camera-pose, urgent and frame-dependent worn paths.
        // Retain the lock on a miss so a changing player still takes it only once.
        let mut locked = None;
        let request = if let Request::Idle(stamp) = request {
            let presentation = self.revision(*lifetime, state);
            let cache = frame.cache.lock().unwrap();
            if sample_skin
                && cache::enabled()
                && let Some(sample) = &cache.retained
                && let Some(layers) = sample.idle(
                    retained::Revision {
                        stamp,
                        presentation,
                        due: true,
                        camera_replay: None,
                    },
                    life_tick,
                    actor,
                    view,
                    retained::Key::at_camera_tick(state, &frame.motion.context, partial_tick),
                )
            {
                return Some(SharedRenderLayers::retained(layers, state, render));
            }
            locked = Some(cache);
            Request::Paced(Some(stamp))
        } else {
            request
        };
        let (assets, layout) = if state.pack {
            let pack = self.pack.as_ref()?;
            (pack.assets.as_ref(), pack.layout.as_ref())
        } else {
            (self.assets.as_deref()?, self.layout.as_ref())
        };
        // Local swings follow the physics clock; remote swings blend their last two ticks.
        let swing_source = state
            .local_swing
            .map(|progress| (progress.bedrock, progress.frame_alpha))
            .or_else(|| state.remote_swing().map(|pair| (pair, None)));
        let swing = swing_source.map(|(pair, alpha)| {
            LocalSwingProgress::interpolate(pair, alpha.unwrap_or(partial_tick))
        });
        let swing_changed = state.samples_swing_poses
            && swing_source.is_some_and(|(pair, _)| {
                pair[0] != pair[1] || swing != Some(frame.motion.input.attack_time)
            });
        let swell_changed = frame.needs_swell_sampling(actor);
        let rotation_changed = frame.needs_rotation_sampling();
        let local_walk = frame.samples_local_walk(state);
        let walk_changed = frame.needs_walk_sampling() || local_walk;
        let motion_changed = swell_changed || rotation_changed || walk_changed;
        if !state.samples_layers(actor, &frame.motion.context) && !swing_changed && !motion_changed
        {
            if paced {
                locked
                    .unwrap_or_else(|| frame.cache.lock().unwrap())
                    .retained = None;
            }
            return Some(completed());
        }
        let camera_inputs_changed = std::iter::once(&frame.motion)
            .chain(frame.previous_motion.iter())
            .any(|motion| {
                camera_rotation != motion.context.camera_rotation
                    || camera_position != motion.context.camera_position
            });
        let pose_inputs_changed = camera_inputs_changed
            || rotation_changed
            || walk_changed
            || partial_tick != frame.motion.context.frame_alpha;
        let previous_motion = frame.previous_motion.as_ref().unwrap_or(&frame.motion);
        let context = &frame.motion.context;
        let interpolate_walk_distance = context.is_local_first_person && context.main_hand_is_spear;
        // Both endpoints read the frame's rotation and walk, retaining their other inputs.
        let sample_frame = |input: ActorTickInput| {
            let current = frame.motion.input;
            let input = if rotation_changed {
                input.sample_rotation(frame.previous_rotation, current, partial_tick)
            } else {
                input
            };
            if local_walk {
                let mut input = state
                    .java
                    .local_body
                    .sample_walk(
                        input,
                        &state.motion,
                        state.java.motion.body_frame_alpha.unwrap_or(partial_tick),
                        interpolate_walk_distance,
                    )
                    .unwrap_or(input);
                if query::actor_flag(actor, protocol_ids::ActorFlag::Baby.wire_value()) {
                    input.move_speed *= tick::BABY_MOVE_SPEED_SCALE;
                }
                input
            } else if walk_changed {
                input.sample_walk(
                    frame.previous_walk,
                    current,
                    partial_tick,
                    interpolate_walk_distance,
                )
            } else {
                input
            }
        };
        let current_input = sample_frame(frame.motion.input);
        let previous_input = sample_frame(previous_motion.input);
        let camera_read = std::cell::Cell::new(false);
        let evaluator = evaluation::Evaluator {
            assets,
            pack: state.pack,
            layout,
            program: None,
            actor,
            input: &current_input,
            context,
            anim_tick: frame.motion.anim_tick,
            anim_time: None,
            swell_amount: None,
            frame: Some(view),
            presentation_alpha: None,
            query_history: None,
            life_tick,
            finished: (false, false),
            state_time: 0.0,
            rest_pivots: Some(&state.layer_models.rest_pivots),
            bones: state.posed_bones(),
            bone_names: state.posed_bone_names(),
            camera_read: Some(&camera_read),
        };
        let allowance = FRAME_PASSES_PER_ACTOR * molang_tick_budget(assets, state.rig_binding);
        let geometry = assets
            .rig_geometries()
            .get(state.geometry_binding)?
            .geometry;
        let java = request == Request::Java
            && !state.pack
            && matches!(actor.kind(), ActorKind::Player { .. })
            && !state.java.motion.vanilla_posture
            && !context.is_local_first_person
            && !state.may_replace_geometry(geometry)
            && *remaining_ops >= allowance
            && frame.independent_pose(&evaluator, state);
        let sample_skin = sample_skin && !java;
        let mut budget = EvalBudget {
            actor_left: allowance,
            world_left: remaining_ops,
            work_left: MAX_RUNTIME_POSE_WORK_PER_ACTOR_FRAME,
            used: 0,
            stack: OperandStack::lease(),
            static_draw: None,
        };
        if request == Request::Visibility
            && let Some(visibility) = visibility::sample(&evaluator, state, swing, &mut budget)
        {
            let mut layers = completed().unwrap_or_clone();
            layers.visibility = visibility;
            return Some(SharedRenderLayers::from(layers));
        }
        let mut scratch = locked.unwrap_or_else(|| frame.cache.lock().unwrap());
        let FrameSamplingCache {
            variables: variable_scratch,
            previous: previous_scratch,
            current: current_scratch,
            layers: layer_cache,
            pass,
            compositions,
            mask,
            mapped,
            replay: [previous_replay, current_replay],
            retained,
            visibility: _,
            layer_timing: _,
            paced: _,
        } = &mut *scratch;
        let native_remote = !state.pack
            && matches!(actor.kind(), ActorKind::Player { .. })
            && !context.is_local
            && !context.is_local_player
            && !context.is_local_first_person;
        let ordinary_remote = native_remote && !state.urgent_pose(actor, context);
        // A dormant spear clip needs no camera replay. Alternate geometry can select its own
        // camera channels, so retain both live endpoints when a layer can replace the body.
        let camera_pose = frame.samples_camera_poses()
            || (state.may_sample_camera
                && (!ordinary_remote
                    || state.may_replace_geometry(geometry)
                    || frame
                        .motion
                        .sampling
                        .as_ref()
                        .is_none_or(|plan| plan.camera_output)));
        let camera_resample = camera_pose && camera_inputs_changed;
        let due = matches!(request, Request::Paced(_));
        let revision = match request {
            Request::Remote(stamp) | Request::Paced(Some(stamp))
                if native_remote && (ordinary_remote || due) && !frame.samples_camera_poses() =>
            {
                Some(retained::Revision {
                    stamp,
                    presentation: self.revision(*lifetime, state),
                    due,
                    camera_replay: (due && camera_pose).then_some(camera_resample),
                })
            }
            _ => None,
        };
        // Skipped frames draw the last sample even where its inputs cannot prove it unchanged.
        let keep = matches!(
            request,
            Request::Remote(_) | Request::Paced(_) | Request::Java
        );
        let mut retained = if cache::enabled() {
            Some(retained.get_or_insert_with(|| retained::Sample::new(&evaluator, state, frame)))
        } else {
            None
        };
        if let Some(retained) = retained.as_mut() {
            retained.keep = keep;
            let key = retained::Key::new(
                &evaluator,
                state,
                motion_changed,
                swing,
                sample_skin,
                java,
                revision,
            );
            if state.samples_worn_setup(context)
                || revision.is_none_or(|revision| revision.due)
                    && frame.motion.sampling.as_ref().is_some_and(|plan| {
                        !plan.covers(state.controllers.len())
                            && !tick_only_blink(&evaluator, state, |count| plan.covers(count))
                    })
            {
                retained.begin(key);
            } else if let Some(layers) =
                retained.get(key, &evaluator, &frame.motion.variables, &mut budget)
            {
                return Some(SharedRenderLayers::retained(layers, state, render));
            }
        }
        let moving = sampling::Moving {
            time: true,
            walk: walk_changed,
            rotation: rotation_changed,
            swing: swing_changed,
        };
        let mut variables = variable_scratch.lease(&frame.motion.variables);
        let rig = assets.rig_bindings().get(state.rig_binding)?;
        let Ok(held_item_scale) = sampling::prepare_variables(
            &evaluator,
            state,
            swing,
            moving,
            &mut variables,
            &mut budget,
        ) else {
            return Some(fallback());
        };
        let body_swing_changed = frame.samples_swing_poses && swing_changed;
        let isolated_motion = !java
            && frame.motion_poses.is_some()
            && (motion_changed || body_swing_changed || camera_resample);
        let (mut endpoints, scale, sampled_clips) = if isolated_motion {
            let amount = actor.creeper_swell_amount(partial_tick);
            let endpoint_moving = sampling::Moving {
                time: false,
                ..moving
            };
            let Ok(previous) = previous_motion.sample(
                evaluation::Evaluator {
                    input: &previous_input,
                    ..evaluator
                },
                state,
                (amount, swing, endpoint_moving),
                camera_resample,
                false,
                &mut budget,
                previous_scratch,
                previous_replay,
            ) else {
                return Some(fallback());
            };
            let Ok(current) = frame.motion.sample(
                evaluator,
                state,
                (amount, swing, endpoint_moving),
                camera_resample,
                true,
                &mut budget,
                current_scratch,
                current_replay,
            ) else {
                return Some(fallback());
            };
            let scale = current.scale;
            (Some((previous, current)), scale, None)
        } else {
            let scale = if motion_changed {
                let Ok(scale) =
                    tick::scale::evaluate_model(&evaluator, rig, &mut variables, &mut budget)
                else {
                    return Some(fallback());
                };
                scale
            } else {
                None
            };
            let sampled_clips = if !java
                && (swing_changed
                    || (frame.motion.samples_camera_poses && pose_inputs_changed)
                    || (motion_changed
                        && state
                            .motion_sampling
                            .as_ref()
                            .is_some_and(|sampling| sampling.samples_clips())))
            {
                let Ok(clips) = clips::sample(
                    &evaluator,
                    &mut variables,
                    state,
                    clips::ClipHistory {
                        clips: &frame.motion.clips,
                        clocks: &state.clips.clocks,
                        controllers: &state.controllers,
                        journal: &frame.motion.journal,
                        server_effects: &frame.motion.server_effects,
                    },
                    state.motion_sampling.as_deref().filter(|_| motion_changed),
                    !motion_changed,
                    &mut budget,
                    current_replay,
                ) else {
                    return Some(fallback());
                };
                Some(clips)
            } else {
                None
            };
            (None, scale, sampled_clips)
        };
        let sampled_scale = frame
            .motion
            .sampling
            .as_ref()
            .filter(|_| motion_changed)
            .and_then(|sampling| sampling.sampled_scale(rig, scale, state.scale));
        if sampled_clips.is_none()
            && endpoints.is_none()
            && frame.selection_effects.apply(&mut variables).is_err()
        {
            return Some(fallback());
        }
        let (bones, names, channels) = state.animated_skeleton();
        let mut sampled_local = if java {
            None
        } else if let Some((_, current)) = endpoints.as_mut() {
            let Ok(local) = pose::sample_clips_reused(
                &current.evaluator,
                &mut current.variables,
                bones,
                pose::ChannelBones::bound(names, channels),
                current.clips,
                &mut budget,
            ) else {
                return Some(fallback());
            };
            Some(local)
        } else if (frame.motion.samples_camera_poses && pose_inputs_changed)
            || body_swing_changed
            || motion_changed
        {
            let Ok(local) = pose::sample_clips_reused(
                &evaluator,
                &mut variables,
                bones,
                pose::ChannelBones::bound(names, channels),
                sampled_clips.unwrap_or(&frame.motion.clips),
                &mut budget,
            ) else {
                return Some(fallback());
            };
            Some(local)
        } else {
            None
        };
        let sampled_previous_local = if let Some((previous, current)) = endpoints.as_mut() {
            let Some(history) = frame.motion_poses.as_ref() else {
                return Some(fallback());
            };
            let Some(local) = sampled_local.as_mut() else {
                return Some(fallback());
            };
            let Ok(sampled_previous) = pose::sample_clips_reused(
                &previous.evaluator,
                &mut previous.variables,
                bones,
                pose::ChannelBones::bound(names, channels),
                previous.clips,
                &mut budget,
            ) else {
                return Some(fallback());
            };
            let sampled_motion_mask = match &state.motion_sampling {
                Some(_) if camera_resample => Some(motion_sampling::full_mask(names.len(), mask)),
                Some(sampling) => Some(sampling.mask_into(
                    assets,
                    names,
                    Some(channels),
                    current.clips.iter().chain(previous.clips.iter()).copied(),
                    None,
                    mask,
                )),
                None => None,
            };
            Some(history.sample(local, sampled_previous, sampled_motion_mask))
        } else {
            None
        };
        let motion_previous = match &sampled_previous_local {
            Some(local) => {
                let Some(pose) =
                    compositions.compose(None, true, state.posed_bones().len(), local, |pose| {
                        state.compose_into(local, pose)
                    })
                else {
                    return Some(fallback());
                };
                Some(pose)
            }
            None => None,
        };
        let pose = match &sampled_local {
            Some(local) => {
                let Some(pose) =
                    compositions.compose(None, false, state.posed_bones().len(), local, |pose| {
                        state.compose_into(local, pose)
                    })
                else {
                    return Some(fallback());
                };
                Some(pose)
            }
            None => None,
        };
        if sampled_local.is_none() && frame.retained_pose_effects.apply(&mut variables).is_err() {
            return Some(fallback());
        }
        // Scheduled scripts run after the bones, so their writes replace the pose's.
        let scheduled = &frame.motion.clip_event_effects;
        let applied = match endpoints.as_mut() {
            Some((previous, current)) => previous_motion
                .clip_event_effects
                .apply(&mut previous.variables)
                .and_then(|()| scheduled.apply(&mut current.variables))
                .map(|()| current.variables.publish_writes(&mut variables)),
            None => scheduled.apply(&mut variables),
        };
        if applied.is_err()
            || state
                .apply_parent_setup(&evaluator, &mut variables, &mut budget)
                .is_err()
        {
            return Some(fallback());
        }
        let render_rig = render::RenderRig {
            binding: state.rig_binding,
            geometry,
            bone_names: state.posed_bone_names(),
            skeletons: &state.layer_models.skeletons,
        };
        let Ok(rendered) = render::evaluate_render_cached(
            &evaluator,
            &mut variables,
            render_rig,
            &mut budget,
            Some(layer_cache),
            match retained.as_deref_mut().filter(|sample| sample.cacheable()) {
                Some(sample) => sample.take_render(),
                None => render
                    .as_deref_mut()
                    .map(std::mem::take)
                    .unwrap_or_default(),
            },
            pass.get_or_insert_with(Default::default),
        ) else {
            return Some(fallback());
        };
        let visibility = rendered.visibility;
        let Some(mut layers) = rendered.layers else {
            return Some(fallback());
        };
        if let Some((previous, current)) = endpoints.as_mut() {
            let render_writes = state
                .motion_sampling
                .as_ref()
                .is_some_and(|sampling| sampling.samples_render_writes());
            // Authored writes retain each geometry endpoint's ordinary inputs.
            for endpoint in [previous, current] {
                if state
                    .apply_parent_setup(&endpoint.evaluator, &mut endpoint.variables, &mut budget)
                    .is_err()
                {
                    return Some(fallback());
                }
                if render_writes
                    && !matches!(
                        render::evaluate_render(
                            &endpoint.evaluator,
                            &mut endpoint.variables,
                            render_rig,
                            &mut budget,
                        ),
                        Ok(render::RenderEvaluation {
                            layers: Some(_),
                            ..
                        })
                    )
                {
                    return Some(fallback());
                }
            }
        }
        let (mut layer_endpoints, clips, previous_clips) = match endpoints.as_mut() {
            Some((previous, current)) => (
                Some((
                    (&previous.evaluator, &mut *previous.variables),
                    (&current.evaluator, &mut *current.variables),
                )),
                current.clips,
                previous.clips,
            ),
            None => (None, sampled_clips.unwrap_or(&frame.motion.clips), &[][..]),
        };
        let mut sampled_geometries = BTreeMap::new();
        for (index, layer) in layers.iter_mut().enumerate() {
            layer.sampled_scale = sampled_scale;
            let previous = state
                .render
                .get(index)
                .filter(|previous| previous.geometry == layer.geometry)
                .or_else(|| {
                    state
                        .render
                        .iter()
                        .find(|previous| previous.geometry == layer.geometry)
                });
            let layer_inputs_changed = if pose.is_none()
                && previous.is_some()
                && let Some(geometry) = layer.geometry
            {
                match camera::layer_needs_pose_sampling(
                    &evaluator,
                    clips,
                    geometry,
                    camera::LayerInputs {
                        variables: &variables,
                        completed: &state.variables,
                        presentation_changed: pose_inputs_changed,
                    },
                    &mut budget,
                ) {
                    Ok(changed) => changed,
                    Err(_) => return Some(fallback()),
                }
            } else {
                false
            };
            let sampled = match (&pose, layer.geometry) {
                (Some(pose), None) => Some(Arc::clone(pose)),
                (_, Some(geometry))
                    if pose.is_some() || previous.is_none() || layer_inputs_changed =>
                {
                    if let std::collections::btree_map::Entry::Vacant(entry) =
                        sampled_geometries.entry(geometry)
                    {
                        let (layer_evaluator, layer_variables) = layer_endpoints
                            .as_mut()
                            .map_or((&evaluator, &mut *variables), |(_, current)| {
                                (current.0, &mut *current.1)
                            });
                        let Ok(mut local) = render::sample_layer_local(
                            layer_evaluator,
                            layer_variables,
                            &state.layer_models.skeletons,
                            clips,
                            geometry,
                            mapped,
                            &mut budget,
                        ) else {
                            return Some(fallback());
                        };
                        let Some(Some(skeleton)) = state.layer_models.skeletons.get(&geometry)
                        else {
                            return Some(fallback());
                        };
                        let previous_local = if let Some((previous, _)) = layer_endpoints.as_mut() {
                            let Ok(sampled_previous) = render::sample_layer_local(
                                previous.0,
                                &mut *previous.1,
                                &state.layer_models.skeletons,
                                previous_clips,
                                geometry,
                                mapped,
                                &mut budget,
                            ) else {
                                return Some(fallback());
                            };
                            Some(match frame.motion_layers.get(&geometry) {
                                Some(history) => {
                                    let sampled_mask = match &state.motion_sampling {
                                        Some(_) if camera_resample => Some(
                                            motion_sampling::full_mask(skeleton.names.len(), mask),
                                        ),
                                        Some(sampling) => Some(sampling.mask_into(
                                            assets,
                                            &skeleton.names,
                                            None,
                                            clips.iter().chain(previous_clips).copied(),
                                            Some(geometry),
                                            mask,
                                        )),
                                        None => None,
                                    };
                                    history.sample(&mut local, sampled_previous, sampled_mask)
                                }
                                None => sampled_previous,
                            })
                        } else {
                            None
                        };
                        let Some(current) = compositions.compose(
                            Some(geometry),
                            false,
                            skeleton.bones.len(),
                            &local,
                            |pose| skeleton.compose_into(&local, pose),
                        ) else {
                            return Some(fallback());
                        };
                        let previous = match previous_local {
                            Some(local) => {
                                let Some(previous) = compositions.compose(
                                    Some(geometry),
                                    true,
                                    skeleton.bones.len(),
                                    &local,
                                    |pose| skeleton.compose_into(&local, pose),
                                ) else {
                                    return Some(fallback());
                                };
                                previous
                            }
                            None => Arc::clone(&current),
                        };
                        entry.insert((previous, current));
                    }
                    sampled_geometries
                        .get(&geometry)
                        .map(|(_, current)| Arc::clone(current))
                }
                _ => None,
            };
            if let Some(pose) = sampled {
                layer.previous_pose = match layer.geometry {
                    None => motion_previous
                        .as_ref()
                        .map_or_else(|| Arc::clone(&pose), Arc::clone),
                    Some(geometry) => sampled_geometries
                        .get(&geometry)
                        .map_or_else(|| Arc::clone(&pose), |(previous, _)| Arc::clone(previous)),
                };
                layer.pose = pose;
            } else if let Some(previous) = previous {
                layer.previous_pose = Arc::clone(&previous.previous_pose);
                layer.pose = Arc::clone(&previous.pose);
            } else if layer.geometry.is_some() {
                return Some(fallback());
            }
            if let Some(previous) = previous
                && previous.hidden_bones == layer.hidden_bones
            {
                layer.hidden_bones = Arc::clone(&previous.hidden_bones);
            }
        }
        let skin = match sampled_local.as_deref().filter(|_| sample_skin) {
            Some(local) if !state.skin.layers.is_empty() => skin_layers::sample(
                state,
                &evaluator,
                &variables,
                (local, sampled_previous_local.as_deref()),
                Some(&layers),
                &mut budget,
            )
            .map(Cow::Owned),
            _ if sample_skin && !state.skin.layers.is_empty() => {
                skin_layers::refresh(state, &evaluator, &variables, &layers, &mut budget)
            }
            _ => Ok(Cow::Borrowed(state.skin.layers.as_slice())),
        };
        // An unsampled body draws its tick pose, so the head keeps its tick angles too.
        let head_rotation = state.head_rotation.map(|tick| {
            sampled_local
                .as_deref()
                .and_then(|local| {
                    HeadRotation::sampled(
                        &state.bones,
                        &state.bone_names,
                        local,
                        sampled_previous_local.as_deref(),
                    )
                })
                .unwrap_or(tick)
        });
        let complete = skin.is_ok();
        let skin = skin.unwrap_or(Cow::Borrowed(state.skin.layers.as_slice()));
        if complete && let Some(retained) = retained.filter(|sample| sample.cacheable()) {
            let skin = match skin {
                Cow::Borrowed(skin) if !sample_skin || skin.is_empty() => Cow::Borrowed(&[][..]),
                skin => Cow::Owned(skin.into_owned()),
            };
            let shared = retained.store(
                ActorRenderLayers {
                    render: Cow::Owned(layers),
                    visibility,
                    skin,
                    held_item_scale,
                    head_rotation,
                },
                camera_read.get() || (camera_pose && !pose_inputs_changed),
            );
            return Some(SharedRenderLayers::retained(shared, state, render));
        }
        let layers = ActorRenderLayers {
            render: Cow::Owned(layers),
            visibility,
            skin,
            held_item_scale,
            head_rotation,
        };
        Some(if render.is_some() {
            SharedRenderLayers(SharedSample::Inline(layers))
        } else {
            SharedRenderLayers::from(layers)
        })
    }
}

impl FrameState {
    /// Only replay-free motion can omit both endpoints. Scale and clip writes can reach layers.
    fn independent_pose(&self, evaluator: &Evaluator<'_>, state: &ActorRigState) -> bool {
        let independent = |controllers| {
            std::iter::once(&self.motion)
                .chain(self.previous_motion.iter())
                .all(|endpoint| {
                    !endpoint.has_script_writes()
                        && endpoint
                            .sampling
                            .as_ref()
                            .is_some_and(|plan| plan.independent_pose(controllers))
                })
        };
        if !self.retained_pose_effects.is_empty() {
            return false;
        }
        if self.selection_effects.is_empty() && independent(state.controllers.len()) {
            return true;
        }
        tick_only_blink(evaluator, state, independent)
    }
}

/// A transition-only blink runs last. Its tick writes and random draws are in selection_effects.
fn tick_only_blink(
    evaluator: &Evaluator<'_>,
    state: &ActorRigState,
    covered: impl Fn(usize) -> bool,
) -> bool {
    let Some((last, planned)) = state.controllers.split_last() else {
        return false;
    };
    if !covered(planned.len())
        || skin_layers::blink_controller(evaluator.layout, state) != Some(last.controller)
    {
        return false;
    }
    let assets = evaluator.assets;
    let blink = &assets.controllers()[last.controller];
    assets.controller_states()[blink.first_state as usize..][..usize::from(blink.state_count)]
        .iter()
        .all(|state| state.animation_count == 0)
}

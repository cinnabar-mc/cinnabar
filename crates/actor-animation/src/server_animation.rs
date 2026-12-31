//! Packet-selected animation states share the actor's clocks and script budget.
use super::{tick::WeightedClip, *};

/// Compiles a packet expression outside the world owner, receiving its declared version.
pub type ServerAnimationCompiler = fn(&str, i32) -> Option<assets::MolangProgram>;

#[derive(Debug)]
pub(super) struct StopCode {
    program: assets::MolangProgram,
    layout: VariableLayout,
}

#[derive(Debug)]
pub struct Request {
    animation: Arc<str>,
    controller: Arc<str>,
    next_state: Arc<str>,
    stop: Option<Arc<StopCode>>,
    blend_out: f32,
}

#[derive(Clone, Debug)]
struct Definition {
    request: Arc<Request>,
    symbol: u32,
    /// Whether the clip moves or turns the body, so Java's pose would replace it.
    poses_biped: bool,
}

#[derive(Clone, Debug)]
struct Playing {
    definition: usize,
    started: u64,
    variables: MolangVariables,
}

#[derive(Clone, Debug)]
struct Outgoing {
    playing: Playing,
    changed: u64,
    duration: f32,
}

#[derive(Clone, Debug)]
pub(super) struct Controller {
    name: Arc<str>,
    definitions: Vec<Definition>,
    current: Option<Playing>,
    outgoing: Option<Outgoing>,
}

impl ActorAnimationStore {
    pub fn prepare_server_animation(
        &mut self,
        action: &protocol::ActorActionEvent,
    ) -> Option<Arc<Request>> {
        let protocol::ActorActionKind::Custom {
            animation,
            controller,
            next_state,
            stop_expression,
            stop_expression_version,
        } = &action.kind
        else {
            return None;
        };
        let stop = if stop_expression.is_empty() {
            None
        } else {
            let compiled = self
                .server_compiler
                .and_then(|compile| compile(stop_expression, *stop_expression_version));
            let Some(program) = compiled else {
                self.stats.invalid_server_stop_expressions =
                    self.stats.invalid_server_stop_expressions.saturating_add(1);
                return None;
            };
            let layout = VariableLayout::from_symbols(program.symbols());
            Some(Arc::new(StopCode { program, layout }))
        };
        Some(Arc::new(Request {
            animation: Arc::clone(animation),
            controller: Arc::clone(controller),
            next_state: Arc::clone(next_state),
            stop,
            blend_out: if action.data.is_finite() {
                action.data.max(0.0)
            } else {
                0.0
            },
        }))
    }

    pub fn start_server_animation(&mut self, runtime_id: u64, request: Arc<Request>) {
        let Some(lifetime) = self.runtime_to_lifetime.get(&runtime_id) else {
            return;
        };
        let Some(state) = self.rigs.get_mut(lifetime) else {
            return;
        };
        let catalog = if state.pack {
            self.pack.as_ref().map(|pack| (&pack.assets, &pack.layout))
        } else {
            self.assets.as_ref().map(|assets| (assets, &self.layout))
        };
        let Some((assets, layout)) = catalog else {
            return;
        };
        let Some(clip) = assets.server_animation_clip(state.geometry_binding, &request.animation)
        else {
            return;
        };
        let Some(clip) = assets.animation_clips().get(clip as usize) else {
            return;
        };
        let symbol = clip.symbol;
        let poses_biped = state.clip_poses_biped(assets, clip);
        let now = self.completed_tick.saturating_sub(state.lifetime_epoch);
        let controllers = &mut state.server_animations;
        let find_controller =
            |list: &[Controller]| list.iter().position(|c| c.name == request.controller);
        let mut index = find_controller(controllers);
        let existing = index.and_then(|i| controllers[i].find(&request.animation));
        if existing.is_none()
            && controllers
                .iter()
                .map(|c| c.definitions.len())
                .sum::<usize>()
                >= MAX_ACTOR_ACTION_HISTORY
        {
            // A later packet can still target a finished clip or use its blend duration.
            let reclaimed = controllers.iter_mut().any(|c| {
                let finished = c.name != request.controller
                    && c.one_shot_finished(
                        assets,
                        state.geometry_binding,
                        &state.clips.clocks,
                        now,
                    );
                c.evict_unused(&request, finished)
            });
            if !reclaimed {
                return;
            }
            controllers.retain(|c| !c.definitions.is_empty());
            index = find_controller(controllers);
        }
        let controller = match index {
            Some(index) => &mut controllers[index],
            None => {
                controllers.push(Controller {
                    name: Arc::clone(&request.controller),
                    definitions: Vec::new(),
                    current: None,
                    outgoing: None,
                });
                controllers.last_mut().unwrap()
            }
        };
        let definition = Definition {
            request,
            symbol,
            poses_biped,
        };
        let definition = match existing {
            Some(index) => {
                controller.definitions[index] = definition;
                index
            }
            None => {
                controller.definitions.push(definition);
                controller.definitions.len() - 1
            }
        };
        controller.change(Some(definition), now, runtime_id);
        state.refresh_motion_plan(assets, layout);
        if let Some(ui) = state.ui_animation.as_mut() {
            ui.server_animations.clone_from(&state.server_animations);
        }
        if let Some(ui) = state.paper_doll_animation.as_mut() {
            ui.server_animations.clone_from(&state.server_animations);
        }
        state.replay = None;
    }
}

impl ActorRigState {
    /// Whether `clip` moves or turns a standard body part, or a bone one hangs from. Scaling
    /// alone hides or resizes a part without posing it.
    fn clip_poses_biped(
        &self,
        assets: &RuntimeEntityAssets,
        clip: &assets::EntityAnimationClip,
    ) -> bool {
        let (bones, names, bound) = self.animated_skeleton();
        let mut body = vec![false; bones.len()];
        for part in render_model::BipedBones::new(names).0 {
            let mut bone = part;
            while let Some(index) = bone
                && !std::mem::replace(&mut body[index], true)
            {
                bone = bones[index].parent;
            }
        }
        let first = clip.first_channel as usize;
        let channels = first..first.saturating_add(clip.channel_count as usize);
        let mut channel_bones = pose::ChannelBones::bound(names, bound);
        assets
            .animation_channels()
            .get(channels)
            .is_some_and(|channels| {
                channels.iter().any(|channel| {
                    channel.property != assets::EntityAnimationProperty::Scale
                        && channel_bones
                            .resolve(channel)
                            .is_some_and(|bone| body.get(bone) == Some(&true))
                })
            })
    }

    /// Whether an animation the server started poses the body at the completed tick.
    pub(super) fn server_poses_biped(&self, assets: &RuntimeEntityAssets) -> bool {
        let now = self.completed_tick.saturating_sub(self.lifetime_epoch);
        self.server_animations.iter().any(|controller| {
            controller.poses_biped(assets, self.geometry_binding, &self.clips.clocks, now)
        })
    }
}

impl Controller {
    /// Whether a clip still playing at `now` poses the body. A waiting or finished one does not.
    fn poses_biped(
        &self,
        assets: &RuntimeEntityAssets,
        geometry: usize,
        clocks: &clock::ClipClocks,
        now: u64,
    ) -> bool {
        let outgoing = self.outgoing.as_ref().map(|outgoing| &outgoing.playing);
        self.current.iter().chain(outgoing).any(|playing| {
            let definition = &self.definitions[playing.definition];
            if !definition.poses_biped {
                return false;
            }
            let Ok(index) = resolve(assets, geometry, definition.symbol) else {
                return false;
            };
            let clip = &assets.animation_clips()[index];
            let basis = clock::Basis::Lifetime;
            let time = clocks.get(&(index, playing.started, basis)).map_or_else(
                || {
                    let delay = clocks.delays.get(&(clip.symbol, playing.started, basis));
                    elapsed(now, playing.started) - delay.copied().unwrap_or(0.0)
                },
                |clock| clock.time,
            );
            time >= 0.0
                && (clip.loop_mode != EntityAnimationLoop::Once
                    || time <= clip.length_seconds.get())
        })
    }

    /// State names are scoped to the controller that received the packet.
    fn find(&self, name: &str) -> Option<usize> {
        self.definitions
            .iter()
            .position(|d| d.request.animation.as_ref() == name)
    }

    /// A scripted clock can rewind and a stop expression can still trigger a transition.
    fn one_shot_finished(
        &self,
        assets: &RuntimeEntityAssets,
        geometry: usize,
        clocks: &clock::ClipClocks,
        now: u64,
    ) -> bool {
        let Some(playing) = &self.current else {
            return false;
        };
        let definition = &self.definitions[playing.definition];
        let Ok(index) = resolve(assets, geometry, definition.symbol) else {
            return false;
        };
        let clip = &assets.animation_clips()[index];
        if definition.request.stop.is_some()
            || clip.loop_mode != EntityAnimationLoop::Once
            || clip.anim_time_update.is_some()
        {
            return false;
        }
        let delay = if assets
            .clip_schedule(clip.symbol)
            .is_some_and(|s| s.start_delay.is_some())
        {
            let Some(&delay) =
                clocks
                    .delays
                    .get(&(clip.symbol, playing.started, clock::Basis::Lifetime))
            else {
                return false;
            };
            delay
        } else {
            0.0
        };
        elapsed(now, playing.started) - delay > clip.length_seconds.get()
    }

    /// Reclaims one slot under pressure, preserving the incoming transition chain and blend.
    fn evict_unused(&mut self, incoming: &Request, finished: bool) -> bool {
        let replacing = self.name == incoming.controller;
        let mut live = [false; MAX_ACTOR_ACTION_HISTORY];
        let mut next = if replacing {
            self.find(&incoming.next_state)
        } else if finished {
            None
        } else {
            self.current.as_ref().map(|playing| playing.definition)
        };
        while let Some(index) = next {
            if live[index] {
                break;
            }
            live[index] = true;
            next = self.find(&self.definitions[index].request.next_state);
        }
        let blending = if replacing {
            self.current
                .as_ref()
                .filter(|playing| self.definitions[playing.definition].request.blend_out > 0.0)
        } else {
            self.outgoing.as_ref().map(|outgoing| &outgoing.playing)
        };
        if let Some(playing) = blending {
            live[playing.definition] = true;
        }
        let Some(slot) = live[..self.definitions.len()]
            .iter()
            .position(|&used| !used)
        else {
            return false;
        };
        if replacing {
            self.outgoing = None;
        }
        if self
            .current
            .as_ref()
            .is_some_and(|playing| playing.definition == slot)
        {
            self.current = None;
        }
        self.definitions.remove(slot);
        for playing in self.current.iter_mut().chain(
            self.outgoing
                .iter_mut()
                .map(|outgoing| &mut outgoing.playing),
        ) {
            if playing.definition > slot {
                playing.definition -= 1;
            }
        }
        true
    }

    fn change(&mut self, definition: Option<usize>, now: u64, seed: u64) {
        self.outgoing = self.current.take().and_then(|playing| {
            let duration = self.definitions[playing.definition].request.blend_out;
            (duration > 0.0).then_some(Outgoing {
                playing,
                changed: now,
                duration,
            })
        });
        self.current = definition.map(|definition| Playing {
            definition,
            started: now,
            variables: self.definitions[definition]
                .request
                .stop
                .as_ref()
                .map_or_else(MolangVariables::default, |stop| stop.layout.fresh(seed)),
        });
    }
}

pub(super) struct SelectionInput<'a> {
    pub(super) geometry: usize,
    pub(super) clocks: &'a clock::ClipClocks,
    pub(super) advance: bool,
}

pub(super) fn select(
    evaluator: &Evaluator<'_>,
    variables: &mut MolangVariables,
    controllers: &mut [Controller],
    input: SelectionInput<'_>,
    clips: &mut Vec<WeightedClip>,
    budget: &mut EvalBudget<'_>,
) -> Result<(), EvalError> {
    let SelectionInput {
        geometry,
        clocks,
        advance,
    } = input;
    for controller in controllers {
        budget.charge_work()?;
        if advance {
            let transition = if let Some(playing) = controller.current.as_mut() {
                let definition = &controller.definitions[playing.definition];
                if let Some(stop) = definition.request.stop.as_ref() {
                    let clip_index = resolve(evaluator.assets, geometry, definition.symbol)?;
                    let clip = &evaluator.assets.animation_clips()[clip_index];
                    let elapsed = elapsed(evaluator.life_tick, playing.started);
                    let clock = clocks.get(&(clip_index, playing.started, clock::Basis::Lifetime));
                    let finished =
                        clock.map_or(elapsed >= clip.length_seconds.get(), |clock| clock.finished);
                    let time = clock.map_or(elapsed, |clock| clock.time);
                    playing.variables.copy_named_from(
                        stop.program.symbols(),
                        evaluator.assets.molang_symbols(),
                        variables,
                    );
                    playing.variables.inherit_write_capture(variables);
                    playing.variables.clear_temporaries();
                    let stop_evaluator = Evaluator {
                        layout: &stop.layout,
                        program: Some(&stop.program),
                        anim_tick: evaluator.life_tick.saturating_sub(playing.started),
                        anim_time: Some(time),
                        finished: (finished, finished),
                        ..*evaluator
                    };
                    let stopped = stop_evaluator
                        .run(0, &mut playing.variables, 0.0, budget)?
                        .truthy();
                    variables.copy_named_from(
                        evaluator.assets.molang_symbols(),
                        stop.program.symbols(),
                        &playing.variables,
                    );
                    stopped.then(|| Arc::clone(&definition.request.next_state))
                } else {
                    None
                }
            } else {
                None
            };
            if let Some(next) = transition {
                let target = controller.find(&next);
                controller.change(target, evaluator.life_tick, evaluator.actor.runtime_id());
            }
        }
        let amount = controller.outgoing.as_ref().map_or(1.0, |outgoing| {
            (elapsed(evaluator.life_tick, outgoing.changed) / outgoing.duration).clamp(0.0, 1.0)
        });
        if let Some(outgoing) = controller.outgoing.as_ref() {
            append(
                evaluator.assets,
                geometry,
                &controller.definitions[outgoing.playing.definition],
                &outgoing.playing,
                1.0 - amount,
                clips,
            )?;
        }
        if let Some(playing) = controller.current.as_ref() {
            append(
                evaluator.assets,
                geometry,
                &controller.definitions[playing.definition],
                playing,
                amount,
                clips,
            )?;
        }
        if advance && amount >= 1.0 {
            controller.outgoing = None;
        }
    }
    Ok(())
}

/// Packet definitions can select clips outside the entity's initially bound animation graph.
pub(super) fn dependency_clips(
    assets: &RuntimeEntityAssets,
    geometry: usize,
    controllers: &[Controller],
) -> Vec<usize> {
    controllers
        .iter()
        .flat_map(|controller| &controller.definitions)
        .filter_map(|definition| resolve(assets, geometry, definition.symbol).ok())
        .collect()
}

fn elapsed(now: u64, started: u64) -> f32 {
    now.saturating_sub(started) as f32 * ANIMATION_TICK_SECONDS
}

fn resolve(assets: &RuntimeEntityAssets, geometry: usize, symbol: u32) -> Result<usize, EvalError> {
    let geometry = assets
        .rig_geometries()
        .get(geometry)
        .ok_or(EvalError::Invalid)?
        .geometry;
    assets
        .clip_for_geometry(symbol, geometry)
        .map(|clip| clip as usize)
        .ok_or(EvalError::Invalid)
}

fn append(
    assets: &RuntimeEntityAssets,
    geometry: usize,
    definition: &Definition,
    playing: &Playing,
    weight: f32,
    clips: &mut Vec<WeightedClip>,
) -> Result<(), EvalError> {
    if weight > f32::EPSILON {
        clips.push(WeightedClip {
            clip: resolve(assets, geometry, definition.symbol)?,
            weight,
            started_tick: playing.started,
            clock: clock::Basis::Lifetime,
            time: 0.0,
            loop_ends: 0.0,
            blend: None,
        });
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A packet definition with a named transition and a visible outgoing blend.
    fn request(controller: &str, animation: &str, next: &str) -> Request {
        Request {
            animation: animation.into(),
            controller: controller.into(),
            next_state: next.into(),
            stop: None,
            blend_out: 0.5,
        }
    }

    #[test]
    fn eviction_preserves_blends_and_reachable_cycles_across_index_changes() {
        let mut controller = Controller {
            name: "main".into(),
            definitions: [("idle", ""), ("a", "b"), ("b", "a"), ("fade", "")]
                .into_iter()
                .map(|(name, next)| Definition {
                    request: Arc::new(request("main", name, next)),
                    symbol: 0,
                    poses_biped: false,
                })
                .collect(),
            current: None,
            outgoing: None,
        };
        controller.change(Some(3), 0, 0);
        controller.change(Some(1), 1, 0);
        let other = request("other", "start", "");
        assert!(controller.evict_unused(&other, false));
        assert!(!controller.evict_unused(&other, false));
        assert_eq!(controller.find("idle"), None);
        assert_eq!(
            controller.current.as_ref().unwrap().definition,
            controller.find("a").unwrap()
        );
        assert_eq!(
            controller.outgoing.as_ref().unwrap().playing.definition,
            controller.find("fade").unwrap()
        );
        assert!(controller.evict_unused(&request("main", "start", "b"), false));
        assert!(controller.find("fade").is_none());
        assert!(controller.find("b").is_some());
    }
}

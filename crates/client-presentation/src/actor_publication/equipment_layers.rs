//! Equipment publication keeps authored worn poses beneath the selected player body.

use super::*;
use crate::presentation::actors::ActorPresentationBatch;
use crate::presentation::equipment::{JavaGrip, RemoteEquipment};
use actor_animation::AnimatedActor;

/// Adds held and worn layers using the local actor identity and inventory facts.
/// Cape artwork is applied afterward and may replace a worn wing texture.
pub(super) fn attach(
    batch: &mut ActorPresentationBatch,
    (equipment, remote_equipment): (&mut EquipmentRuntime, &mut RemoteEquipment),
    stream: &WorldStream,
    mut render_frame: Option<&mut actor_animation::ActorRenderFrame<'_>>,
    poses: &super::layers::LayerPoses<'_>,
    frame: (f32, f32, Option<&render_scene::UiGlintSettings>, bool),
    decoration_indices: &mut Vec<usize>,
    mut style_of: impl FnMut(
        &render_model::ActorRigSubmission,
        bool,
        &[actor_animation::RenderTextureLayer],
    ) -> crate::presentation::entity_layers::ControllerStyle,
) {
    let (partial_tick, delta_seconds, glint_settings, local_coverage) = frame;
    remote_equipment.wearing_elytra.clear();
    // Capture the original range before appending equipment. Each new layer moves out of
    // the runtime's scratch, leaving its capacity available to the next body.
    for index in 0..batch.submissions.len() {
        let runtime_id = batch.submissions[index].input.identity.runtime_id;
        let admitted = poses.remote_skin_layers.owner(runtime_id);
        let mut local;
        let mut retained = None;
        let input = if runtime_id == poses.local_runtime_id {
            local = local_equipment(stream, runtime_id, poses.local_equipment);
            &mut local
        } else if let Some(owner) = admitted {
            let (input, layers, frame) = remote_equipment.dressing(stream, owner.actor, owner.slot);
            retained = Some((layers, (frame, owner.reused)));
            input
        } else {
            remote_equipment.resolve(stream, runtime_id)
        };
        if input.is_empty() {
            continue;
        }
        let runtime_skin = batch.body_render_skin(index);
        let body = &mut batch.submissions[index];
        let owner = admitted
            .map(|owner| owner.actor)
            .or_else(|| stream.authority().actor(runtime_id));
        // Occlusion may have measured this actor in a grip its pose did not take.
        input.java = poses.java_posed.get(&runtime_id).map(|_| JavaGrip {
            blocking: owner.is_some_and(|actor| actor.is_using_item()),
        });
        let local_rig = local_coverage && runtime_id == poses.local_runtime_id;
        // The covered local body draws its UI layers.
        let ui_layers = local_rig
            .then(|| stream.authority().actor_ui_layers(runtime_id))
            .flatten();
        // Roots follow the controller models this frame draws, not the completed tick's.
        // Only owners that may draw other models read the frame's layers for them.
        let follows_frame = !local_rig
            && admitted.map_or_else(
                || {
                    render_frame
                        .as_ref()
                        .is_some_and(|frame| frame.may_replace_body_geometry(runtime_id))
                },
                |owner| owner.follows_frame,
            );
        let emote = poses.emote(runtime_id);
        // Paced native players share the sample already taken at admission.
        let reads_layers = !local_rig
            && layers::LayerPoses::reads_equipment_layers(runtime_skin, emote.is_some(), || {
                follows_frame
            });
        let requested = render_frame
            .as_mut()
            .filter(|_| reads_layers)
            .and_then(|frame| {
                if input.java.is_some() && runtime_skin == Some(true) {
                    frame.java_layers(runtime_id)
                } else {
                    frame.layers_with_skin(runtime_id)
                }
            });
        let rig = admitted
            .map(|owner| *owner.rig)
            .or_else(|| stream.authority().actor_rig(runtime_id))
            .map(|rig| {
                if local_rig {
                    rig
                } else {
                    render_frame
                        .as_mut()
                        .map_or(rig, |frame| frame.sample_equipment_properties(rig))
                }
            });
        let frame_layers = requested.as_ref();
        let animation = owner.zip(rig.map(|mut rig| {
            if let Some(layers) = frame_layers.filter(|_| follows_frame) {
                rig.render = &layers.render;
            }
            if let Some(layers) = ui_layers.as_ref() {
                rig.render = &layers.render;
                rig.visibility = layers.visibility;
                rig.held_item_scale = layers.held_item_scale;
            }
            emote.map_or(rig, |pose| pose.snapshot(rig))
        }));
        // The controller layers that style the body: its emote's, its UI's or this frame's.
        let style_layers = if render_frame.is_none() {
            None
        } else if let Some(pose) = emote {
            Some(pose.render.as_slice())
        } else if let Some(layers) = &ui_layers {
            Some(&*layers.render)
        } else {
            frame_layers.map(|layers| &*layers.render)
        };
        // Vanilla tints a burning body without its worn equipment.
        let burning = owner.is_some_and(|actor| !actor.shows_damage() && actor.shows_fire());
        let style = runtime_skin
            .zip(style_layers)
            .map(|(runtime_skin, layers)| {
                let mut style = style_of(body, runtime_skin, layers);
                if burning {
                    style.overlay_rgba8 = body.overlay_rgba8;
                }
                style
            })
            .filter(|style| (style.overlay_rgba8, style.light) != (body.overlay_rgba8, body.light));
        // Lend the equipment builder just the two inherited words, leaving the unmasked
        // body and both owned pose handles in the submission buffer.
        let original = (body.overlay_rgba8, body.light);
        if let Some(style) = style {
            (body.overlay_rgba8, body.light) = (style.overlay_rgba8, style.light);
        }
        let animation = animation.as_ref().map(|(owner, rig)| {
            crate::presentation::equipment::EquipmentAnimation {
                owner,
                rig,
                frame_alpha: partial_tick,
                delta_seconds,
            }
        });
        let wings = {
            let (wings, replay) = if let Some(((layers, stamp), animation)) =
                retained.zip(animation)
            {
                equipment.remote_layers(body, input, poses.combat_visuals, animation, layers, stamp)
            } else {
                let wings = equipment
                    .layers_for_profile(body, input, poses.combat_visuals, animation)
                    .wearing_elytra;
                (wings, None)
            };
            (body.overlay_rgba8, body.light) = original;
            let emit = |mut layer: crate::presentation::equipment::EquipmentPresentation| {
                if input
                    .decorated_item(layer.submission.input.identity.layer)
                    .is_some()
                {
                    decoration_indices.push(batch.submissions.len());
                }
                animate_glint(&mut layer.submission, partial_tick, glint_settings);
                layer
                    .submission
                    .material
                    .glint
                    .select_profile(poses.combat_visuals);
                animate_material_glint(&mut layer.submission, partial_tick, glint_settings);
                batch
                    .artwork
                    .push(layer.submission.input.identity, Some(layer.location));
                batch.submissions.push(layer.submission);
            };
            if let Some(draws) = replay {
                draws.for_each(emit);
            } else {
                equipment.drain_layers().for_each(emit);
            }
            wings
        };
        if wings {
            remote_equipment.wearing_elytra.insert(runtime_id);
        }
    }
}

/// Reuses inventory facts while reading pose flags after this frame's local pose synchronization.
pub(super) fn local_equipment(
    stream: &WorldStream,
    runtime_id: u64,
    inventory: &crate::presentation::equipment::ActorEquipmentInput,
) -> crate::presentation::equipment::ActorEquipmentInput {
    let actor = stream.authority().actor(runtime_id);
    crate::presentation::equipment::ActorEquipmentInput {
        sneaking: actor.is_some_and(|actor| actor.is_sneaking()),
        sleeping: actor.is_some_and(|actor| actor.is_sleeping()),
        ..inventory.clone()
    }
}

/// Animates the glint of a `GLINT` material layer as worn glint scrolls: from the actor's
/// interpolated tick, with the glint accessibility settings applied.
pub(super) fn animate_material_glint(
    submission: &mut render_model::ActorRigSubmission,
    partial_tick: f32,
    settings: Option<&render_scene::UiGlintSettings>,
) {
    if submission.material.state.is_some_and(|state| state.glint) {
        worn_glint(
            &mut submission.material.glint,
            submission.input.completed_tick,
            partial_tick,
            settings,
        );
    }
}

/// Sets a worn glint's clock to `completed_tick + partial_tick` and applies the settings.
fn worn_glint(
    glint: &mut render_model::ActorGlint,
    completed_tick: u64,
    partial_tick: f32,
    settings: Option<&render_scene::UiGlintSettings>,
) {
    glint.time_seconds =
        (completed_tick as f32 + partial_tick) * simulation_clock::TICK_DURATION.as_secs_f32();
    if let Some(settings) = settings {
        glint.strength = settings.strength;
        glint.speed = settings.speed;
    }
}

/// Applies the glint accessibility settings and starts held-item glint scrolling at the
/// draw's interpolated tick; worn equipment keeps the clock its own layer set.
pub(super) fn animate_glint(
    submission: &mut render_model::ActorRigSubmission,
    partial_tick: f32,
    settings: Option<&render_scene::UiGlintSettings>,
) {
    let glint = &mut submission.material.glint;
    if let Some(settings) = settings {
        glint.strength = settings.strength;
        glint.speed = settings.speed;
    }
    if glint.texture == render_model::GlintTexture::Item {
        glint.time_seconds = (submission.input.completed_tick as f32 + partial_tick)
            * simulation_clock::TICK_DURATION.as_secs_f32();
    }
}

#[cfg(test)]
mod material_glint_tests {
    use super::*;

    #[test]
    fn material_glint_scrolls_smoothly_with_the_accessibility_settings() {
        let mut glint = render_model::ActorGlint::default();
        let settings = render_scene::UiGlintSettings {
            strength: 0.25,
            speed: 0.5,
        };
        worn_glint(&mut glint, 40, 0.5, Some(&settings));
        let tick = simulation_clock::TICK_DURATION.as_secs_f32();
        assert_eq!(glint.time_seconds, 40.5 * tick);
        assert_eq!((glint.strength, glint.speed), (0.25, 0.5));
        let mut later = glint;
        worn_glint(&mut later, 40, 0.75, Some(&settings));
        assert!(
            later.time_seconds > glint.time_seconds,
            "moves between ticks"
        );
    }
}

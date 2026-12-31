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
    mut style_of: impl FnMut(
        &render_model::ActorRigSubmission,
        bool,
        &[actor_animation::RenderTextureLayer],
    ) -> crate::presentation::entity_layers::ControllerStyle,
) -> std::collections::BTreeSet<u64> {
    let (partial_tick, delta_seconds, glint_settings, local_coverage) = frame;
    let mut wearing_elytra = std::collections::BTreeSet::new();
    crate::presentation::actors::attach_layers(
        batch,
        &mut (equipment, remote_equipment),
        |(equipment, remote_equipment), body, runtime_skin| {
            let runtime_id = body.input.identity.runtime_id;
            let held = remote_equipment.check_admission(body);
            let mut local;
            let (input, assembly) = if runtime_id == poses.local_runtime_id {
                local = local_equipment(stream, runtime_id, poses.local_equipment);
                (&mut local, None)
            } else {
                let (input, assembly) = remote_equipment.resolve_for_draw(stream, runtime_id);
                (input, Some(assembly))
            };
            if input.is_empty() {
                return &mut [];
            }
            if held {
                let layers = assembly
                    .expect("only remote players replay")
                    .held_layers(body, partial_tick);
                for layer in layers.iter_mut() {
                    animate_glint(&mut layer.submission, partial_tick, glint_settings);
                }
                return layers;
            }
            let owner = stream.authority().actor(runtime_id);
            // Occlusion may have measured this actor in a grip its pose did not take.
            input.java = poses.java_posed.get(&runtime_id).map(|posed| JavaGrip {
                blocking: posed.blocking,
            });
            let local_rig = local_coverage && runtime_id == poses.local_runtime_id;
            // The covered local body draws its UI layers.
            let ui_layers = local_rig
                .then(|| stream.authority().actor_ui_layers(runtime_id))
                .flatten();
            // Roots follow the controller models this frame draws, not the completed tick's.
            // Only owners that may draw other models read the frame's layers for them.
            let follows_frame = !local_rig
                && render_frame
                    .as_ref()
                    .is_some_and(|frame| frame.may_replace_body_geometry(runtime_id));
            let emote = poses.emote(runtime_id);
            // One lookup serves both the roots and the style below.
            let frame_layers = render_frame
                .as_mut()
                .filter(|_| {
                    !local_rig && (follows_frame || (runtime_skin.is_some() && emote.is_none()))
                })
                .and_then(|frame| {
                    if input.java.is_some() && runtime_skin == Some(true) {
                        frame.java_layers(runtime_id)
                    } else {
                        frame.layers_with_skin(runtime_id)
                    }
                });
            let animation = owner.zip(stream.authority().actor_rig(runtime_id).map(|rig| {
                let mut rig = if local_rig
                    || (rig.held_item_scale.is_none() && rig.visibility.hide_held_items.is_none())
                {
                    rig
                } else if let Some(layers) =
                    frame_layers.as_deref().filter(|_| input.java.is_none())
                {
                    // Native roots, style and held-item gates read the same sample.
                    actor_animation::ActorRigSnapshot {
                        held_item_scale: layers.held_item_scale,
                        visibility: layers.visibility,
                        ..rig
                    }
                } else {
                    render_frame
                        .as_mut()
                        .map_or(rig, |frame| frame.sample_equipment_properties(rig))
                };
                if let Some(layers) = frame_layers.as_deref().filter(|_| follows_frame) {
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
                frame_layers.as_deref().map(|layers| &*layers.render)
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
                .filter(|style| {
                    (style.overlay_rgba8, style.light) != (body.overlay_rgba8, body.light)
                });
            // Most bodies draw their equipment in their own style, so only the rest are copied.
            let styled_body = style.map(|style| render_model::ActorRigSubmission {
                overlay_rgba8: style.overlay_rgba8,
                light: style.light,
                ..body.clone()
            });
            let body = styled_body.as_ref().unwrap_or(body);
            let animation = animation.as_ref().map(|(owner, rig)| {
                crate::presentation::equipment::EquipmentAnimation {
                    owner,
                    rig,
                    frame_alpha: partial_tick,
                    delta_seconds,
                }
            });
            let selected = if let (Some(assembly), Some(animation)) = (assembly, animation)
                && emote.is_none()
                && let Some(revision) = stream.authority().actor_presentation_revision(runtime_id)
            {
                equipment.remote_layers(
                    assembly,
                    body,
                    input,
                    poses.combat_visuals,
                    animation,
                    revision,
                )
            } else {
                equipment.layers_for_profile(body, input, poses.combat_visuals, animation)
            };
            if selected.wearing_elytra {
                wearing_elytra.insert(runtime_id);
            }
            for layer in selected.layers.iter_mut() {
                animate_glint(&mut layer.submission, partial_tick, glint_settings);
            }
            selected.layers
        },
    );
    wearing_elytra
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

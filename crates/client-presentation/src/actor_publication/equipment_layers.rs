//! Equipment publication keeps authored worn poses beneath the selected player body.

use super::*;
use crate::presentation::actors::ActorPresentationBatch;
use crate::presentation::equipment::{ActorEquipmentInput, RemoteEquipment};

/// Resolve immutable slot facts on the body's sampling lane. Leave styling, controller
/// allowances and mesh registration in draw order. A persona or replacement model may
/// be visible beyond the base box, in which case attachment can still read the slots.
pub(super) fn sample_remote_items(
    stream: &WorldStream,
    body: &render_model::ActorRigSubmission,
    view: Option<&render_model::ActorCullView>,
    storage: &mut Option<Box<Option<ActorEquipmentInput>>>,
) {
    let slots = RemoteEquipment::new(stream, body.input.identity.runtime_id);
    if slots.drawable()
        && (storage.is_some()
            || view.is_none()
            || render_model::actor_rig_submission_is_visible(body, view.copied()))
    {
        **storage.get_or_insert_with(Box::default) = Some(slots.input());
    }
}

/// Adds held and worn layers using the local actor identity and inventory facts.
/// Cape artwork is applied afterward and may replace a worn wing texture.
pub(super) fn attach(
    batch: &mut ActorPresentationBatch,
    equipment: &mut EquipmentRuntime,
    stream: &WorldStream,
    mut render_frame: Option<&mut actor_animation::ActorRenderFrame<'_>>,
    poses: &super::layers::LayerPoses<'_>,
    frame: (f32, f32, Option<&render_scene::UiGlintSettings>, bool),
    mut style_of: impl FnMut(
        &render_model::ActorRigSubmission,
        bool,
        Option<&mut actor_animation::ActorRenderFrame<'_>>,
    ) -> Option<crate::presentation::entity_layers::ControllerStyle>,
) -> std::collections::BTreeSet<u64> {
    let (partial_tick, delta_seconds, glint_settings, local_coverage) = frame;
    let mut wearing_elytra = std::collections::BTreeSet::new();
    crate::presentation::actors::attach_layers(
        batch,
        equipment,
        |equipment, body, runtime_skin| {
            let runtime_id = body.input.identity.runtime_id;
            let mut input = if runtime_id == poses.local_runtime_id {
                local_equipment(stream, runtime_id, poses.local_equipment)
            } else if let Some(input) = equipment
                .sampled_items
                .get_mut(&runtime_id)
                .and_then(|slot| slot.take())
            {
                input
            } else {
                let slots = RemoteEquipment::new(stream, runtime_id);
                if runtime_skin.is_some() && poses.emote(runtime_id).is_none() && !slots.drawable()
                {
                    // Preserve controller budget order even when no item needs styling.
                    if let Some(frame) = render_frame.as_deref_mut() {
                        frame.cached_layers(runtime_id);
                    }
                    return &mut [];
                }
                slots.input()
            };
            if poses.java_posed.contains_key(&runtime_id) {
                let using = stream
                    .authority()
                    .actor(runtime_id)
                    .is_some_and(|actor| actor.is_using_item());
                input.java = Some(crate::presentation::equipment::JavaGrip { blocking: using });
            }
            // Resolve style before borrowing this actor's frame sample for its attachment roots.
            let mut styled;
            let body = if let Some(style) = runtime_skin
                .and_then(|runtime_skin| style_of(body, runtime_skin, render_frame.as_deref_mut()))
                .filter(|style| {
                    style.light != body.light || style.overlay_rgba8 != body.overlay_rgba8
                }) {
                styled = body.clone();
                styled.overlay_rgba8 = style.overlay_rgba8;
                styled.light = style.light;
                &styled
            } else {
                body
            };
            let local_rig = local_coverage && runtime_id == poses.local_runtime_id;
            let ui_layers = local_rig
                .then(|| stream.authority().actor_ui_layers(runtime_id))
                .flatten();
            let mut rig = stream.authority().actor_rig(runtime_id);
            if !local_rig && let Some(frame) = render_frame.as_deref_mut() {
                rig = rig.map(|rig| frame.sample_equipment_properties(rig));
                if frame.may_replace_body_geometry(runtime_id) {
                    // Sample even if the rig is missing, preserving shared budget order.
                    if let (Some(layers), Some(rig)) = (frame.cached_layers(runtime_id), &mut rig) {
                        rig.render = &layers.render;
                    }
                }
            }
            if let (Some(layers), Some(rig)) = (&ui_layers, &mut rig) {
                rig.render = &layers.render;
                rig.visibility = layers.visibility;
                rig.held_item_scale = layers.held_item_scale;
            }
            let animation = stream.authority().actor(runtime_id).zip(rig.map(|rig| {
                poses
                    .emote(runtime_id)
                    .map_or(rig, |pose| pose.snapshot(rig))
            }));
            let selected = equipment.layers_for_profile(
                body,
                &input,
                poses.combat_visuals,
                animation.as_ref().map(|(owner, rig)| {
                    crate::presentation::equipment::EquipmentAnimation {
                        owner,
                        rig,
                        frame_alpha: partial_tick,
                        delta_seconds,
                    }
                }),
            );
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
        crate::presentation::equipment::glint_clock_seconds(completed_tick, partial_tick);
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
        glint.time_seconds = crate::presentation::equipment::glint_clock_seconds(
            submission.input.completed_tick,
            partial_tick,
        );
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

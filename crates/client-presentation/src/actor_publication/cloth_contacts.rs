//! Cloth contacts follow the geometry selected for this actor, including worn armor.
use crate::presentation::{
    equipment::{EquipmentRuntime, is_armor_layer},
    skin_layers::is_skin_layer,
};
use render_model::{
    ActorRigGeometry, ActorRigRoute, ActorRigSubmission, EntityRigId,
    hats::cloth::{Collider, placement},
};
use render_scene::ActorRenderScene;
use std::{collections::HashMap, num::NonZeroU64};

/// Evaluates hidden local contacts from the unmasked body, before body-only draw visibility.
#[cfg(test)]
pub(super) fn hidden(
    body: &ActorRigSubmission,
    rig: &actor_animation::ActorRigSnapshot<'_>,
    (stream, input, combat): (
        &chunk_pipeline::WorldStream,
        &crate::presentation::equipment::ActorEquipmentInput,
        render_api::CombatVisuals,
    ),
    (scene, pending, equipment): (
        &ActorRenderScene,
        &mut Vec<ActorRigGeometry>,
        Option<&mut EquipmentRuntime>,
    ),
    (alpha, delta): (f32, f32),
) -> Vec<Collider> {
    let mut equipment = equipment;
    let input =
        super::equipment_layers::local_equipment(stream, body.input.identity.runtime_id, input);
    let animation = stream
        .authority()
        .actor(body.input.identity.runtime_id)
        .map(|owner| crate::presentation::equipment::EquipmentAnimation {
            owner,
            rig,
            frame_alpha: alpha,
            delta_seconds: delta,
        });
    let worn: Vec<_> = if let Some(equipment) = equipment.as_deref_mut() {
        let worn = equipment
            .layers_for_profile(body, &input, combat, animation)
            .layers
            .iter()
            .map(|layer| layer.submission.clone())
            .collect();
        pending.extend(equipment.take_pending_geometries());
        worn
    } else {
        Vec::new()
    };
    let mut contacts = collect(
        body,
        rig,
        &worn,
        scene,
        alpha,
        (pending, equipment.as_deref()),
    );
    contacts.extend(hidden_skin(body, rig, alpha));
    contacts
}

/// Samples hidden persona geometry without publishing texture pages or visible submissions.
#[cfg(test)]
fn hidden_skin(
    body: &ActorRigSubmission,
    rig: &actor_animation::ActorRigSnapshot<'_>,
    alpha: f32,
) -> Vec<Collider> {
    let mut contacts = Vec::new();
    for layer in rig.skin_layers {
        let Some(mesh) = layer.mesh.as_ref() else {
            continue;
        };
        let (Some(previous), Some(current)) = (
            crate::presentation::actors::convert_bones(&layer.previous),
            crate::presentation::actors::convert_bones(&layer.current),
        ) else {
            continue;
        };
        contacts.extend(
            layer
                .geometry
                .bones
                .iter()
                .zip(current.iter())
                .enumerate()
                .filter_map(|(index, (bone, current))| {
                    if layer.hidden_bones.contains(&(index as u32)) {
                        return None;
                    }
                    Collider::sampled_geometry(
                        &bone.name,
                        mesh,
                        index,
                        [*previous.get(index)?, *current],
                        body.world_from_actor,
                        alpha,
                    )
                }),
        );
    }
    contacts
}

/// The pre-attachment batch stays in order while hats append their own submissions.
#[derive(Default)]
pub(super) struct ContactIndex {
    heads: HashMap<(u64, NonZeroU64), usize>,
    links: Vec<(usize, Option<usize>)>,
    pending: HashMap<EntityRigId, usize>,
}

impl ContactIndex {
    /// Reverse insertion preserves the solver's original submission order within each lifetime.
    pub(super) fn rebuild(
        &mut self,
        submissions: &[ActorRigSubmission],
        pending: &[ActorRigGeometry],
    ) {
        self.heads.clear();
        self.links.clear();
        self.pending.clear();
        for (index, draw) in submissions.iter().enumerate().rev() {
            let id = draw.input.identity;
            if draw.route != ActorRigRoute::NoDraw
                && (is_armor_layer(id.layer) || is_skin_layer(id.layer))
            {
                let next = self
                    .heads
                    .insert((id.runtime_id, id.spawn_revision), self.links.len());
                self.links.push((index, next));
            }
        }
        // A later pending definition shadows earlier definitions and the published scene.
        self.pending.extend(
            pending
                .iter()
                .enumerate()
                .map(|(i, geometry)| (geometry.id, i)),
        );
    }

    /// Yields just this lifetime's worn layers, including repeated submissions.
    fn worn(&self, body: &ActorRigSubmission) -> impl Iterator<Item = usize> + '_ {
        let id = body.input.identity;
        let first = self.heads.get(&(id.runtime_id, id.spawn_revision)).copied();
        std::iter::successors(first, |&link| self.links[link].1).map(|link| self.links[link].0)
    }

    /// Samples one body's contacts for all of its fabric attachments.
    pub(super) fn sample(
        &self,
        contacts: &mut Vec<Collider>,
        body: &ActorRigSubmission,
        rig: &actor_animation::ActorRigSnapshot<'_>,
        submissions: &[ActorRigSubmission],
        scene: &ActorRenderScene,
        (alpha, pending, equipment): (f32, &[ActorRigGeometry], Option<&EquipmentRuntime>),
    ) {
        let geometry = |id| {
            self.pending
                .get(&id)
                .map(|&index| &pending[index])
                .or_else(|| scene.geometry(id))
        };
        let body_geometry = geometry(body.input.rig);
        let actor = placement(body.world_from_actor);
        contacts.clear();
        contacts.extend(
            rig.bone_names
                .iter()
                .zip(body.input.current_bones.iter())
                .enumerate()
                .filter_map(|(index, (name, bone))| {
                    body_geometry
                        .and_then(|geometry| {
                            Collider::sampled_geometry(
                                name,
                                geometry,
                                index,
                                [body.input.previous_bones[index], *bone],
                                body.world_from_actor,
                                alpha,
                            )
                        })
                        .or_else(|| {
                            body_geometry
                                .is_none()
                                .then(|| Collider::biped(name, *bone, actor))
                                .flatten()
                        })
                }),
        );
        for index in self.worn(body) {
            let worn = &submissions[index];
            let armor_names = is_armor_layer(worn.input.identity.layer)
                .then(|| equipment.and_then(|equipment| equipment.armor_bone_names(worn.input.rig)))
                .flatten();
            let skin_names = rig
                .skin_layers
                .iter()
                .filter(|layer| {
                    is_skin_layer(worn.input.identity.layer)
                        && worn.input.identity.layer
                            == render_model::ACTOR_LAYER_SKIN_BASE + layer.image.kind.slot() as u8
                })
                .flat_map(|layer| layer.geometry.bones.iter().map(|bone| bone.name.as_ref()));
            let Some(geometry) = geometry(worn.input.rig) else {
                continue;
            };
            contacts.extend(
                armor_names
                    .into_iter()
                    .flatten()
                    .map(AsRef::as_ref)
                    .chain(skin_names)
                    .zip(worn.input.current_bones.iter())
                    .enumerate()
                    .filter_map(|(index, (name, bone))| {
                        Collider::sampled_geometry(
                            name,
                            geometry,
                            index,
                            [worn.input.previous_bones[index], *bone],
                            worn.world_from_actor,
                            alpha,
                        )
                    }),
            );
        }
    }
}

#[cfg(test)]
/// Builds body and worn contacts from the same bone transforms used by the current draw.
pub(super) fn collect(
    body: &ActorRigSubmission,
    rig: &actor_animation::ActorRigSnapshot<'_>,
    submissions: &[ActorRigSubmission],
    scene: &ActorRenderScene,
    alpha: f32,
    (pending, equipment): (&[ActorRigGeometry], Option<&EquipmentRuntime>),
) -> Vec<Collider> {
    let mut index = ContactIndex::default();
    index.rebuild(submissions, pending);
    let mut contacts = Vec::new();
    index.sample(
        &mut contacts,
        body,
        rig,
        submissions,
        scene,
        (alpha, pending, equipment),
    );
    contacts
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn indexed_layers_match_the_draw_scan_without_visiting_other_actors() {
        let body = crate::presentation::actors::local_diagnostic_presentation(
            1,
            0,
            1,
            render_api::PoseGeneration::new(1),
            [0.0; 3],
            0.0,
            0.0,
        )
        .unwrap()
        .submission;
        let mut draws = Vec::new();
        for layer in 0..render_api::MAX_SKIN_ANIMATION_LAYERS {
            for id in 1..=128 {
                let mut draw = body.clone();
                draw.input.identity.runtime_id = id;
                draw.input.identity.layer = render_model::ACTOR_LAYER_SKIN_BASE + layer as u8;
                draw.route = ActorRigRoute::Compiled;
                draws.push(draw);
            }
        }
        let mut stale = draws[0].clone();
        stale.input.identity.spawn_revision =
            NonZeroU64::new(body.input.identity.spawn_revision.get() + 1).unwrap();
        draws.push(stale);
        let mut hidden = draws[0].clone();
        hidden.route = ActorRigRoute::NoDraw;
        draws.push(hidden);
        let mut index = ContactIndex::default();
        index.rebuild(&draws, &[]);
        let reference: Vec<_> = draws
            .iter()
            .enumerate()
            .filter_map(|(index, draw)| {
                let id = draw.input.identity;
                (id.runtime_id == body.input.identity.runtime_id
                    && id.spawn_revision == body.input.identity.spawn_revision
                    && draw.route != ActorRigRoute::NoDraw
                    && (is_skin_layer(id.layer) || is_armor_layer(id.layer)))
                .then_some(index)
            })
            .collect();
        assert_eq!(index.worn(&body).collect::<Vec<_>>(), reference);
        let (visits, allocations) = test_alloc::count(|| {
            index.rebuild(&draws, &[]);
            index.worn(&body).count()
        });
        assert_eq!(visits, render_api::MAX_SKIN_ANIMATION_LAYERS);
        assert!(visits < draws.len());
        assert_eq!(allocations, 0);
        index.rebuild(&[], &[]);
        assert_eq!(index.worn(&body).count(), 0);
    }
}

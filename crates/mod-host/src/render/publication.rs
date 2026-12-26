//! Publication reads resource identities and bounded metadata, never mesh or shader contents.

use super::*;

/// Checks only the new import's segment while its primitive data is already being admitted.
pub(super) fn matches_next(committed: &Primitives, staged: &Primitives, next: &Primitives) -> bool {
    /// Matches one incoming list without revisiting any earlier import's elements.
    fn segment<T: PartialEq>(committed: &[T], offset: usize, next: &[T]) -> bool {
        next.is_empty() || committed.get(offset..offset + next.len()) == Some(next)
    }
    segment(&committed.decals, staged.decals.len(), &next.decals)
        && segment(&committed.ribbons, staged.ribbons.len(), &next.ribbons)
        && segment(&committed.beams, staged.beams.len(), &next.beams)
        && segment(
            &committed.billboards,
            staged.billboards.len(),
            &next.billboards,
        )
}

/// Compares pass revisions and mutable parameters without walking shader source strings.
pub(super) fn same_passes(current: &[Pass], next: &[Pass]) -> bool {
    current.len() == next.len()
        && current.iter().zip(next).all(|(current, next)| {
            current.revision == next.revision
                && current.order == next.order
                && current.enabled == next.enabled
                && current.params == next.params
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Supplies distinct decals without requiring a shader or a component fixture.
    fn primitives(centers: &[f32]) -> Primitives {
        Primitives {
            decals: centers
                .iter()
                .map(|x| mod_render::Decal {
                    center: [*x, 0., 0.],
                    radius: 1.,
                    color: [1.; 4],
                    progress: 0.,
                    style: mod_render::DecalStyle::Disc,
                })
                .collect(),
            ..Default::default()
        }
    }

    #[test]
    fn actor_lifetime_checks_deduplicate_mask_members_and_frozen_candidates() {
        let mut render = RenderState::new();
        let actor = mod_api::drawing::MaskEntity {
            connection: 1,
            dimension: 0,
            runtime_id: 7,
            spawn_revision: 1,
        };
        render.masks.bind(mod_api::drawing::DrawingSession {
            connection: actor.connection,
            dimension: actor.dimension,
            local: true,
            permissions: mod_api::drawing::DrawingPermissions::ALL,
        });
        render.masks.publish_targets(&[(actor, 36)]);
        let target = render.masks.entity(actor.runtime_id).unwrap();
        for _ in 0..2 {
            let mask = render
                .masks
                .create(mod_api::drawing::MaskDepth::Test)
                .unwrap();
            render.masks.select(mask, &[target]).unwrap();
        }
        render.commit_retained();
        let mut transaction = render.transaction();
        transaction.begin_callback();
        assert!(Arc::ptr_eq(&transaction.masks.0, &render.masks.0));
        assert_eq!(render.entity_keys().collect::<Vec<_>>(), [actor.into()]);
        render.masks.publish_targets(&[]);
        assert_eq!(render.entity_keys().collect::<Vec<_>>(), [actor.into()]);
        render.update_entities(Vec::new(), &[actor.into()]).unwrap();
        render.accept(transaction);
        assert!(
            render
                .output()
                .masks
                .iter()
                .all(|mask| mask.entities.is_empty())
        );
    }

    #[test]
    fn discarded_mask_writes_detach_and_never_recycle_handles() {
        use mod_api::drawing::{DrawingPermissions, DrawingSession, MaskDepth};
        let mut native = RenderState::new();
        native.masks.bind(DrawingSession {
            connection: 7,
            permissions: DrawingPermissions::ALL,
            ..Default::default()
        });
        let mut failed = native.transaction();
        let abandoned = failed.masks.create(MaskDepth::Test).unwrap();
        assert!(!Arc::ptr_eq(&failed.masks.0, &native.masks.0));
        drop(failed);
        native.commit_retained();
        assert!(native.output().masks.is_empty());
        let mut guest = native.transaction();
        let accepted = guest.masks.create(MaskDepth::Test).unwrap();
        assert_ne!(accepted, abandoned);
        native.accept(guest);
        assert_eq!(native.output().masks.len(), 1);
        assert!(native.masks.bindings(&[accepted]).is_ok());
        assert!(native.masks.bindings(&[abandoned]).is_err());
    }

    #[test]
    fn lookup_without_through_walls_follows_the_published_observation_set() {
        let mut render = RenderState::new();
        let near = mod_api::drawing::MaskEntity {
            connection: 1,
            dimension: 0,
            runtime_id: 7,
            spawn_revision: 1,
        };
        let far = mod_api::drawing::MaskEntity {
            runtime_id: 8,
            ..near
        };
        render.masks.bind(mod_api::drawing::DrawingSession {
            connection: near.connection,
            dimension: near.dimension,
            local: false,
            permissions: mod_api::drawing::DrawingPermissions {
                entity_observe: true,
                entity_highlight: true,
                ..Default::default()
            },
        });
        render.masks.publish_targets(&[(near, 36), (far, 36)]);
        render.update_entities(vec![near.into()], &[]).unwrap();
        assert!(render.masks.entity(near.runtime_id).is_ok());
        assert_eq!(
            render.masks.entity(far.runtime_id),
            Err(mod_render::masks::MaskError::StaleHandle)
        );
        render.update_entities(Vec::new(), &[]).unwrap();
        assert_eq!(
            render.masks.entity(near.runtime_id),
            Err(mod_render::masks::MaskError::StaleHandle)
        );
    }

    #[test]
    fn primitive_admission_preserves_identity_across_differently_partitioned_imports() {
        let mut render = RenderState::new();
        render.append_primitives(primitives(&[1., 2.])).unwrap();
        render.commit_primitives();
        let committed = Arc::clone(&render.output().primitives);
        let generation = render.generation();
        render.begin_frame();
        render.append_primitives(primitives(&[1.])).unwrap();
        render.append_primitives(primitives(&[2.])).unwrap();
        render.commit_primitives();
        assert!(Arc::ptr_eq(&committed, &render.output().primitives));
        assert_eq!(render.generation(), generation);
        render.begin_frame();
        render.append_primitives(primitives(&[1.])).unwrap();
        render.commit_primitives();
        assert!(!Arc::ptr_eq(&committed, &render.output().primitives));
        assert_eq!(render.output().primitives.decals.len(), 1);
    }

    #[test]
    fn primitive_publication_uses_admission_changes_instead_of_rechecking_contents() {
        let mut render = RenderState::new();
        render.append_primitives(primitives(&[1.])).unwrap();
        render.commit_primitives();
        let committed = Arc::clone(&render.output().primitives);
        render.begin_frame();
        render.append_primitives(primitives(&[2.])).unwrap();
        render.commit_primitives();
        assert!(!Arc::ptr_eq(&committed, &render.output().primitives));
        assert_eq!(render.output().primitives.decals[0].center[0], 2.);
        render.begin_frame();
        render.commit_primitives();
        assert!(render.output().primitives.is_empty());
    }
}

//! Only ordinary native players can replay an assembled body. The animation owner still
//! samples in admission order and the camera tests the newly placed bounds every draw.
use super::*;
use crate::presentation::actors::{SkinKey, place_body};
use bevy::platform::collections::HashMap;
use std::borrow::Cow;

type Pose = Arc<[render_model::RenderBoneTransform]>;

/// Fallback before controller selection and before persona boxes extend the base box.
pub(super) struct Tick {
    bones: [Pose; 2],
    bounds: assets::SkinGeometryBounds,
}

/// The previous sample's actual source allocations, pinned until replacement.
enum Source {
    Tick,
    Sampled([Arc<[actor_animation::BoneTransform]>; 2]),
}

impl Source {
    /// Borrowed layers are the completed tick. Owned layers can change between ticks.
    fn read(
        sample: Option<&actor_animation::SharedRenderLayers<'_>>,
        body: &ActorRigPresentation,
    ) -> Option<Self> {
        let sample = sample?;
        let Cow::Owned(layers) = &sample.render else {
            return Some(Self::Tick);
        };
        let Some(layer) = hand::body_layer(body, layers) else {
            return Some(Self::Tick);
        };
        Some(Self::Sampled([
            Arc::clone(&layer.previous_pose),
            Arc::clone(&layer.pose),
        ]))
    }

    /// A fresh controller evaluation can share the bones but change the style or hand scale.
    /// Those inputs are checked independently when dressing the body.
    fn matches(
        &self,
        sample: &actor_animation::SharedRenderLayers<'_>,
        body: &ActorRigPresentation,
    ) -> bool {
        match (self, &sample.render) {
            (Self::Tick, Cow::Borrowed(_)) => true,
            (Self::Tick, Cow::Owned(layers)) => hand::body_layer(body, layers).is_none(),
            (Self::Sampled([previous, current]), Cow::Owned(layers)) => {
                hand::body_layer(body, layers).is_some_and(|layer| {
                    Arc::ptr_eq(previous, &layer.previous_pose) && Arc::ptr_eq(current, &layer.pose)
                })
            }
            _ => false,
        }
    }
}

struct Body {
    presentation: ActorRigPresentation,
    scale: f32,
    source: Source,
    /// An invalid or missing new sample must fall back to the tick, never to the old sample.
    tick: [Pose; 2],
}

/// Only a standard skin can supply the player's cape.
pub(super) fn cape(profile: &client_world::PlayerProfile) -> Option<&render_api::CapeImage> {
    match &profile.skin {
        protocol::PlayerSkin::Standard(skin) => skin.cape.as_ref(),
        _ => None,
    }
}

/// Replacing the pixel allocation invalidates the old assembly without comparing image bytes.
fn same_cape(left: Option<&render_api::CapeImage>, right: Option<&render_api::CapeImage>) -> bool {
    match (left, right) {
        (Some(a), Some(b)) => {
            (a.width, a.height) == (b.width, b.height) && Arc::ptr_eq(&a.rgba8, &b.rgba8)
        }
        (None, None) => true,
        _ => false,
    }
}

#[derive(Default)]
struct Player {
    revision: Option<client_world::ActorPresentationRevision>,
    skin: Option<SkinKey>,
    cape: Option<render_api::CapeImage>,
    hats: Vec<cosmetics::Item>,
    profile: render_api::CombatVisuals,
    body: Option<Body>,
    rank: usize,
    slot: Option<usize>,
    follows_frame: bool,
    used: bool,
    reused: bool,
}

/// Admission facts for an ordinary player, borrowed only until publication finishes.
#[derive(Clone, Copy)]
pub(in super::super) struct Owner<'frame, 'world> {
    pub actor: &'world client_world::ActorSnapshot,
    pub rig: &'frame actor_animation::ActorRigSnapshot<'world>,
    pub profile: Option<&'world client_world::PlayerProfile>,
    pub slot: Option<usize>,
    pub follows_frame: bool,
    pub reused: bool,
}

/// Ranked references live for one frame only. Recycling keeps their empty allocation.
#[derive(Default)]
pub(in super::super) struct RemoteSkinLayers<'a> {
    pub(super) rigs: Vec<RankedRig<'a>>,
    pub(super) skins: HashMap<u64, actor_animation::SharedRenderLayers<'static>>,
    players: HashMap<u64, Player>,
}

impl<'a> RemoteSkinLayers<'a> {
    /// Number of owners still holding a prepared body.
    #[cfg(test)]
    pub(super) fn retained_players(&self) -> usize {
        self.players
            .values()
            .filter(|player| player.body.is_some())
            .count()
    }

    /// Transfers empty world-borrowing storage and drops this frame's persona samples.
    pub(super) fn recycle<'b>(mut self) -> RemoteSkinLayers<'b> {
        self.rigs.clear();
        self.skins.clear();
        RemoteSkinLayers {
            rigs: reuse_storage(self.rigs),
            skins: self.skins,
            players: self.players,
        }
    }

    /// A missed frame, emote, Java pose or withdrawal ends the assembly's lifetime.
    pub(super) fn finish(&mut self) {
        self.players
            .retain(|_, player| std::mem::take(&mut player.used));
    }

    /// Reuses the actor and rig already found during admission, even on a pose miss.
    pub(in super::super) fn owner(&self, id: u64) -> Option<Owner<'_, 'a>> {
        let player = self.players.get(&id)?;
        let (_, actor, rig, profile) = &self.rigs[player.rank];
        debug_assert_eq!(actor.runtime_id, id);
        Some(Owner {
            actor,
            rig,
            profile: *profile,
            slot: player.slot,
            follows_frame: player.follows_frame,
            reused: player.reused,
        })
    }

    /// The sampled persona, if this frame replaced the tick's skin layers.
    pub(in super::super) fn get(
        &self,
        id: &u64,
    ) -> Option<&actor_animation::SharedRenderLayers<'static>> {
        self.skins.get(id)
    }

    /// Re-place a previously validated body. Layered geometry keeps its per-layer bounds tests.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn place(
        &mut self,
        stream: &WorldStream,
        actor: &client_world::ActorSnapshot,
        rig: &actor_animation::ActorRigSnapshot<'_>,
        profile: Option<&client_world::PlayerProfile>,
        hats: &[cosmetics::Item],
        view: PoseView,
        rank: usize,
        slot: Option<usize>,
        follows_frame: bool,
    ) -> Option<ActorRigPresentation> {
        let id = actor.runtime_id;
        let entry = self.players.entry(id).or_default();
        entry.rank = rank;
        entry.slot = slot;
        entry.follows_frame = follows_frame;
        entry.reused = false;
        entry.used = true;
        let revision = stream.authority().actor_presentation_revision(id);
        let cape = profile.and_then(cape);
        if revision.is_none()
            || !view.partial_tick.is_finite()
            || entry.revision != revision
            || !entry
                .skin
                .as_ref()
                .is_some_and(|skin| skin.matches_player(profile))
            || !same_cape(entry.cape.as_ref(), cape)
            || entry.profile != view.combat_visuals
            || entry.hats.as_slice() != hats
        {
            entry.revision = revision;
            entry.skin = Some(SkinKey::new(actor, profile));
            entry.cape = cape.cloned();
            entry.hats.clear();
            entry.hats.extend_from_slice(hats);
            entry.profile = view.combat_visuals;
            entry.body = None;
            return None;
        }
        let body = entry.body.as_ref()?;
        let placed = place_body(
            body.presentation.clone(),
            rig,
            actor,
            view.partial_tick,
            Some(body.scale),
        )?;
        entry.reused = true;
        Some(placed)
    }

    /// Keeps the validated fallback endpoints before a frame sample replaces them.
    pub(super) fn tick(&self, body: &ActorRigPresentation) -> Option<Tick> {
        let input = &body.submission.input;
        let entry = self.players.get(&input.identity.runtime_id)?;
        (entry.used && entry.revision.is_some()).then(|| Tick {
            bones: [
                Arc::clone(&input.previous_bones),
                Arc::clone(&input.current_bones),
            ],
            bounds: body.submission.culling_bounds,
        })
    }

    /// The ordered sampler owns the new persona. Only replay a matching pair of body endpoints.
    pub(super) fn check_sample(
        &self,
        sample: Option<&actor_animation::SharedRenderLayers<'_>>,
        body: &mut ActorRigPresentation,
    ) -> (bool, Option<actor_animation::SharedRenderLayers<'static>>) {
        let id = body.submission.input.identity.runtime_id;
        let Some(previous) = self
            .players
            .get(&id)
            .filter(|entry| entry.used && entry.reused)
            .and_then(|entry| entry.body.as_ref())
        else {
            return (false, None);
        };
        if let Some(sample) = sample
            && previous.source.matches(sample, body)
        {
            let skin = match previous.source {
                Source::Tick => None,
                Source::Sampled(_) => sample.owned_skin_sample(),
            };
            return (true, skin);
        }
        let input = &mut body.submission.input;
        [input.previous_bones, input.current_bones] = previous.tick.clone();
        (false, None)
    }

    /// Points a replayed body at the slot its skin model was just readmitted to.
    pub(super) fn readmit(&mut self, body: &ActorRigPresentation) {
        let submission = &body.submission;
        if submission.route != render_model::ActorRigRoute::NoDraw
            && let Some(retained) = self
                .players
                .get_mut(&submission.input.identity.runtime_id)
                .and_then(|entry| entry.body.as_mut())
        {
            retained.presentation.submission.input.rig = submission.input.rig;
        }
    }

    /// Captures the skin slot and posed submission before lighting, style and visibility masks.
    pub(super) fn remember(
        &mut self,
        sample: Option<&actor_animation::SharedRenderLayers<'_>>,
        body: &ActorRigPresentation,
        tick: Tick,
    ) {
        if let Some(entry) = self
            .players
            .get_mut(&body.submission.input.identity.runtime_id)
        {
            entry.reused = false;
            if body.submission.route == render_model::ActorRigRoute::NoDraw {
                entry.body = None;
                return;
            }
            // A selected but non-finite sample leaves the tick bones in place. Such a
            // fallback never admits the sample's persona on a later draw.
            entry.body = Source::read(sample, body)
                .filter(|source| {
                    matches!(source, Source::Tick)
                        || !Arc::ptr_eq(&tick.bones[0], &body.submission.input.previous_bones)
                })
                .map(|source| Body {
                    presentation: {
                        let mut base = body.clone();
                        base.submission.culling_bounds = tick.bounds;
                        base
                    },
                    scale: body.submission.culling_scale(),
                    source,
                    tick: tick.bones,
                });
        }
    }
}

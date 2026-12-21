//! Reuses remote players' finished layers between animation ticks in crowd tick mode.
//!
//! A frame that completes an animation tick records each ordinary remote player's layers as
//! body sampling and layer attachment left them. The next frame takes the full path again and
//! keeps only the players whose layers it reproduced exactly once re-placed. Until the next
//! tick those players skip sampling and layer attachment: each frame places their bodies from
//! their actors, advances their glint clocks and re-resolves their images. Hats, styling and
//! effects still run on them every frame. A player whose actor data, damage overlay or light
//! changes takes the full path for the rest of the tick, and so does one whose rig takes a new
//! presentation revision. Only bodies drawn from their completed tick poses are recorded: a
//! frame-sampled body can change between ticks without any of these.

use super::*;
use crate::presentation::actors::{ActorPresentationBatch, RigPlacementInputs, body_light_at};
use crate::presentation::equipment::glint_clock_seconds;
use crate::presentation::{cape::CapeState, skin_layers::ActorLayerCache, skin_rig::SkinRigCache};
use bevy::platform::collections::HashMap;
use render_api::SkinRgba8;
use render_model::{
    ACTOR_LAYER_BODY, ActorArtworkLocation, ActorRigRoute, ActorRigSubmission, EquipmentRaster,
    MAX_RENDERED_PLAYERS,
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Phase {
    /// Nothing is recorded; every player takes the full path.
    #[default]
    Off,
    /// The frame completed a tick and records the players it draws.
    Capture,
    /// The frame draws the recorded players in full and keeps those it reproduced.
    Verify,
    /// The frame reuses the kept players.
    Replay,
}

/// Actor data whose change sends a player back to the full path.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct ActorKey {
    spawn_revision: u64,
    render_spawn_revision: std::num::NonZeroU64,
    movement_revision: u64,
    metadata_revision: u64,
    overlay_rgba8: u32,
}

impl ActorKey {
    fn of(actor: &client_world::ActorSnapshot, combat: render_api::CombatVisuals) -> Self {
        Self {
            spawn_revision: actor.spawn_revision,
            render_spawn_revision: actor.render_spawn_revision,
            movement_revision: actor.movement_revision,
            metadata_revision: actor.metadata_revision,
            overlay_rgba8: crate::presentation::combat::overlay(actor, combat),
        }
    }
}

/// Where a reused layer's texture comes from in the frame that draws it.
#[derive(Clone, Debug)]
enum Texture {
    /// A layer that draws nothing keeps its texture index.
    None,
    /// A frame-local player skin, registered again in each frame's skin list.
    Skin(SkinRgba8),
    /// A fixed location in the session artwork.
    Artwork(ActorArtworkLocation),
    /// An image the layer cache placed; page updates can move it.
    Image(EquipmentRaster),
}

impl Texture {
    /// Classifies a submission's texture the way publication validates it.
    fn of(
        submission: &ActorRigSubmission,
        batch: &ActorPresentationBatch,
        cache: &ActorLayerCache,
    ) -> Option<Self> {
        if submission.route == ActorRigRoute::NoDraw {
            return Some(Self::None);
        }
        if let Some(image) = cache.image_for(&submission.input.identity) {
            return Some(Self::Image(image.clone()));
        }
        if let Some(location) = batch.artwork.get(&submission.input.identity) {
            return Some(Self::Artwork(*location));
        }
        batch
            .skin_layers
            .get(submission.texture_layer as usize)
            .map(|skin| Self::Skin(skin.clone()))
    }

    fn same(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::None, Self::None) => true,
            (Self::Skin(left), Self::Skin(right)) => left == right,
            (Self::Artwork(left), Self::Artwork(right)) => left == right,
            (Self::Image(left), Self::Image(right)) => {
                (left.width, left.height) == (right.width, right.height)
                    && Arc::ptr_eq(&left.rgba8, &right.rgba8)
            }
            _ => false,
        }
    }
}

/// One recorded submission and how a later frame of the tick re-places it.
struct Layer {
    submission: ActorRigSubmission,
    texture: Texture,
    /// Drawn at the body's own placement, so it moves with the body.
    follows_body: bool,
    /// Its glint clock reads the frame's partial tick.
    glint_clock: bool,
}

impl Layer {
    fn new(
        submission: &ActorRigSubmission,
        texture: Texture,
        body: &[[f32; 4]; 3],
        partial_tick: f32,
    ) -> Self {
        let glint = submission.material.glint.time_seconds;
        Self {
            follows_body: same_rows(&submission.world_from_actor, body),
            glint_clock: glint.to_bits()
                == glint_clock_seconds(submission.input.completed_tick, partial_tick).to_bits(),
            texture,
            submission: submission.clone(),
        }
    }

    /// The submission as this frame draws it, before its texture is resolved.
    fn placed(&self, body: [[f32; 4]; 3], partial_tick: f32) -> ActorRigSubmission {
        let mut submission = self.submission.clone();
        if self.follows_body {
            submission.world_from_actor = body;
        }
        if self.glint_clock {
            submission.material.glint.time_seconds =
                glint_clock_seconds(submission.input.completed_tick, partial_tick);
        }
        submission
    }
}

/// Exact bit equality, so a placement that merely compares equal is not mistaken for the body's.
fn same_rows(left: &[[f32; 4]; 3], right: &[[f32; 4]; 3]) -> bool {
    left.iter()
        .flatten()
        .zip(right.iter().flatten())
        .all(|(left, right)| left.to_bits() == right.to_bits())
}

struct Player {
    key: ActorKey,
    revision: actor_animation::PresentationRevision,
    placement: RigPlacementInputs,
    light: Option<(u8, u8)>,
    layers: Vec<Layer>,
}

/// Frame facts whose change within a tick invalidates every recorded player.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct ReuseContext {
    pub session_id: Option<u64>,
    pub dimension: Option<i32>,
    pub java_mode: bool,
}

/// The frame facts reused layers are placed and admitted with.
#[derive(Clone, Copy)]
pub(super) struct ReuseFrame {
    pub partial_tick: f32,
    pub combat_visuals: render_api::CombatVisuals,
    pub cull_view: Option<ActorCullView>,
}

/// Recorded remote players and the phase of the current tick.
#[derive(Default)]
pub(super) struct RetainedRemotes {
    phase: Phase,
    context: Option<ReuseContext>,
    players: HashMap<u64, Player>,
    /// Ordinary remote bodies drawn from their completed tick this frame, with their placement
    /// inputs and rig revision.
    seeds: Vec<(
        u64,
        RigPlacementInputs,
        actor_animation::PresentationRevision,
    )>,
    /// Players reused this frame and their bodies' placement.
    replays: Vec<(u64, [[f32; 4]; 3])>,
}

impl RetainedRemotes {
    /// Starts a frame that completed `ticks` animation ticks. Disabled reuse records nothing.
    pub(super) fn begin_frame(&mut self, enabled: bool, ticks: u32, context: ReuseContext) {
        self.seeds.clear();
        self.replays.clear();
        if self.context.replace(context) != Some(context) {
            self.invalidate();
        }
        self.phase = match (enabled, ticks, self.phase) {
            (false, ..) => Phase::Off,
            (true, 1.., _) => Phase::Capture,
            (true, 0, Phase::Capture) => Phase::Verify,
            (true, 0, Phase::Verify | Phase::Replay) if !self.players.is_empty() => Phase::Replay,
            (true, 0, _) => Phase::Off,
        };
        if matches!(self.phase, Phase::Off | Phase::Capture) {
            self.players.clear();
        }
    }

    /// How many players this frame reuses.
    #[cfg(test)]
    pub(super) fn replayed(&self) -> usize {
        self.replays.len()
    }

    /// Forgets every recorded player until the next tick, as after a session or pack change.
    pub(super) fn invalidate(&mut self) {
        self.players.clear();
        self.phase = Phase::Off;
    }

    /// Notes an ordinary remote body drawn from its completed tick poses, whose layers this
    /// frame may record.
    pub(super) fn sampled(&mut self, rig: &actor_animation::ActorRigSnapshot<'_>) {
        if matches!(self.phase, Phase::Capture | Phase::Verify) {
            self.seeds.push((
                rig.actor.runtime_id,
                RigPlacementInputs::body(rig),
                rig.presentation_revision,
            ));
        }
    }

    /// Whether `actor`'s recorded layers stand in for sampling it this frame. A player whose
    /// actor data, rig revision, overlay or light changed is forgotten and sampled in full.
    pub(super) fn replays(
        &mut self,
        stream: &WorldStream,
        actor: &client_world::ActorSnapshot,
        revision: actor_animation::PresentationRevision,
        frame: ReuseFrame,
    ) -> bool {
        if self.phase != Phase::Replay {
            return false;
        }
        let Some(player) = self.players.get(&actor.runtime_id) else {
            return false;
        };
        let placed = (player.revision == revision
            && player.key == ActorKey::of(actor, frame.combat_visuals))
        .then(|| player.placement.place(actor, frame.partial_tick))
        .flatten()
        .map(|placement| placement.world_from_model)
        .filter(|body| body_light_at(stream, actor.runtime_id, body) == player.light);
        match placed {
            Some(body) => {
                self.replays.push((actor.runtime_id, body));
                true
            }
            None => {
                self.players.remove(&actor.runtime_id);
                false
            }
        }
    }

    /// Readies the layer cache: recording frames note each layer's image, and a reusing frame
    /// keeps its players' images resident.
    pub(super) fn prepare_layer_cache(&self, cache: &mut ActorLayerCache) {
        match self.phase {
            Phase::Capture | Phase::Verify => cache.record_sources(),
            Phase::Replay => cache.keep_resident(
                self.replays
                    .iter()
                    .filter_map(|(runtime_id, _)| self.players.get(runtime_id))
                    .flat_map(|player| &player.layers)
                    .filter_map(|layer| match &layer.texture {
                        Texture::Image(image) => Some(image.clone()),
                        _ => None,
                    }),
            ),
            Phase::Off => {}
        }
    }

    /// Runs after layer attachment: records or verifies this frame's players, or appends the
    /// reused ones. Returns how many reused bodies it appended.
    pub(super) fn finish_layers(
        &mut self,
        batch: &mut ActorPresentationBatch,
        stream: Option<&WorldStream>,
        frame: ReuseFrame,
        cache: &ActorLayerCache,
        (skin_rigs, capes): (&mut SkinRigCache, &mut CapeState),
    ) -> usize {
        let Some(stream) = stream else {
            self.invalidate();
            return 0;
        };
        match self.phase {
            Phase::Off => 0,
            Phase::Capture => {
                self.capture(batch, stream, frame, cache);
                0
            }
            Phase::Verify => {
                self.verify(batch, stream, frame, cache);
                0
            }
            Phase::Replay => {
                let appended = self.append(batch, frame, cache, skin_rigs);
                capes.keep(
                    appended.iter().filter_map(|&runtime_id| {
                        stream.authority().actor_player_profile(runtime_id)
                    }),
                );
                appended.len()
            }
        }
    }

    /// Each sampled player's rig revision and submission indices, in batch order.
    fn groups(
        &self,
        batch: &ActorPresentationBatch,
    ) -> HashMap<u64, (actor_animation::PresentationRevision, Vec<usize>)> {
        let mut groups: HashMap<u64, (_, Vec<usize>)> = self
            .seeds
            .iter()
            .map(|(runtime_id, _, revision)| (*runtime_id, (*revision, Vec::new())))
            .collect();
        for (index, submission) in batch.submissions.iter().enumerate() {
            if let Some((_, group)) = groups.get_mut(&submission.input.identity.runtime_id) {
                group.push(index);
            }
        }
        groups
    }

    fn capture(
        &mut self,
        batch: &ActorPresentationBatch,
        stream: &WorldStream,
        frame: ReuseFrame,
        cache: &ActorLayerCache,
    ) {
        let groups = self.groups(batch);
        for (runtime_id, placement, revision) in &self.seeds {
            let (Some((_, indices)), Some(actor)) = (
                groups.get(runtime_id),
                stream.authority().actor(*runtime_id),
            ) else {
                continue;
            };
            let Some(body) = indices
                .iter()
                .map(|&index| &batch.submissions[index])
                .find(|submission| submission.input.identity.layer == ACTOR_LAYER_BODY)
                .map(|body| body.world_from_actor)
            else {
                continue;
            };
            let layers: Option<Vec<_>> = indices
                .iter()
                .map(|&index| {
                    let submission = &batch.submissions[index];
                    let texture = Texture::of(submission, batch, cache)?;
                    Some(Layer::new(submission, texture, &body, frame.partial_tick))
                })
                .collect();
            let Some(layers) = layers else {
                continue;
            };
            self.players.insert(
                *runtime_id,
                Player {
                    key: ActorKey::of(actor, frame.combat_visuals),
                    revision: *revision,
                    placement: *placement,
                    light: body_light_at(stream, *runtime_id, &body),
                    layers,
                },
            );
        }
    }

    /// Keeps the players whose full layers this frame equal their re-placed records.
    fn verify(
        &mut self,
        batch: &ActorPresentationBatch,
        stream: &WorldStream,
        frame: ReuseFrame,
        cache: &ActorLayerCache,
    ) {
        let groups = self.groups(batch);
        self.players.retain(|runtime_id, player| {
            let (Some((revision, indices)), Some(actor)) = (
                groups.get(runtime_id),
                stream.authority().actor(*runtime_id),
            ) else {
                return false;
            };
            if player.revision != *revision
                || player.key != ActorKey::of(actor, frame.combat_visuals)
            {
                return false;
            }
            let Some(body) = player
                .placement
                .place(actor, frame.partial_tick)
                .map(|placement| placement.world_from_model)
            else {
                return false;
            };
            body_light_at(stream, *runtime_id, &body) == player.light
                && indices.len() == player.layers.len()
                && indices.iter().zip(&player.layers).all(|(&index, layer)| {
                    let drawn = &batch.submissions[index];
                    let expected = layer.placed(body, frame.partial_tick);
                    Texture::of(drawn, batch, cache)
                        .is_some_and(|texture| texture.same(&layer.texture))
                        && ActorRigSubmission {
                            texture_layer: drawn.texture_layer,
                            ..expected
                        } == *drawn
                })
        });
    }

    /// Appends this frame's reused players within view distance, registering their textures.
    /// Returns the players it appended.
    fn append(
        &mut self,
        batch: &mut ActorPresentationBatch,
        frame: ReuseFrame,
        cache: &ActorLayerCache,
        skin_rigs: &mut SkinRigCache,
    ) -> Vec<u64> {
        let mut skins: Option<HashMap<SkinRgba8, u32>> = None;
        let mut appended = Vec::with_capacity(self.replays.len());
        for (runtime_id, body) in &self.replays {
            let Some(player) = self.players.get(runtime_id) else {
                continue;
            };
            // Bodies were visible when recorded; one that turns out of view keeps drawing
            // until the next tick, which only the frustum would have saved.
            let feet = body.map(|row| row[3]);
            if frame
                .cull_view
                .is_some_and(|view| !view.contains_distance(feet))
            {
                continue;
            }
            appended.push(*runtime_id);
            for layer in &player.layers {
                let mut submission = layer.placed(*body, frame.partial_tick);
                let identity = submission.input.identity;
                match &layer.texture {
                    Texture::None => {}
                    Texture::Artwork(location) => {
                        batch.artwork.insert(identity, *location);
                    }
                    Texture::Image(image) => match cache.location_of(image) {
                        Some(location) => {
                            submission.texture_layer = location.layer();
                            batch.artwork.insert(identity, location);
                        }
                        None => no_draw(&mut submission),
                    },
                    Texture::Skin(skin) => {
                        let index = skins.get_or_insert_with(|| skin_indices(batch));
                        match index.get(skin).copied() {
                            Some(layer) => submission.texture_layer = layer,
                            None if batch.skin_layers.len() < MAX_RENDERED_PLAYERS => {
                                let layer = batch.skin_layers.len() as u32;
                                batch.skin_layers.push(skin.clone());
                                index.insert(skin.clone(), layer);
                                submission.texture_layer = layer;
                            }
                            None => no_draw(&mut submission),
                        }
                    }
                }
                skin_rigs.keep(submission.input.rig);
                batch.submissions.push(submission);
            }
        }
        appended
    }
}

/// The first texture index of each skin already in the frame's list.
fn skin_indices(batch: &ActorPresentationBatch) -> HashMap<SkinRgba8, u32> {
    let mut indices = HashMap::with_capacity(batch.skin_layers.len());
    for (index, skin) in batch.skin_layers.iter().enumerate() {
        indices.entry(skin.clone()).or_insert(index as u32);
    }
    indices
}

/// Draws nothing, as selection does for a layer whose texture cannot be admitted.
fn no_draw(submission: &mut ActorRigSubmission) {
    submission.route = ActorRigRoute::NoDraw;
    submission.texture_layer = u32::MAX;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reuse_records_on_a_tick_then_verifies_then_replays_until_the_next_tick() {
        let context = ReuseContext {
            session_id: Some(1),
            dimension: Some(0),
            java_mode: false,
        };
        let mut retained = RetainedRemotes::default();
        retained.begin_frame(true, 1, context);
        assert_eq!(retained.phase, Phase::Capture);
        retained.begin_frame(true, 0, context);
        assert_eq!(retained.phase, Phase::Verify);
        // Verification that kept no player leaves nothing to replay.
        retained.begin_frame(true, 0, context);
        assert_eq!(retained.phase, Phase::Off);
        retained.begin_frame(true, 2, context);
        assert_eq!(retained.phase, Phase::Capture);
        retained.begin_frame(false, 0, context);
        assert_eq!(retained.phase, Phase::Off);
    }

    #[test]
    fn only_a_matching_clock_follows_the_frame() {
        let mut submission = ActorRigSubmission {
            material: Default::default(),
            culling_bounds: Default::default(),
            input: render_model::ActorRigRenderInput {
                identity: render_model::ActorRenderIdentity {
                    session_id: 1,
                    dimension: 0,
                    runtime_id: 7,
                    spawn_revision: std::num::NonZeroU64::MIN,
                    ingress_sequence: 1,
                    source_tick: None,
                    movement_revision: 1,
                    pose_generation: render_api::PoseGeneration::new(41),
                    layer: ACTOR_LAYER_BODY,
                },
                rig: render_model::EntityRigId(0),
                previous_bones: Arc::from([]),
                current_bones: Arc::from([]),
                completed_tick: 40,
                reset_generation: 1,
            },
            world_from_actor: [
                [1.0, 0.0, 0.0, 2.0],
                [0.0, 1.0, 0.0, 3.0],
                [0.0, 0.0, 1.0, 4.0],
            ],
            texture_layer: 0,
            route: ActorRigRoute::Compiled,
            tint: 0,
            overlay_rgba8: 0,
            uv_anim: render_model::IDENTITY_UV_ANIM,
            light: 0,
        };
        submission.material.glint.time_seconds = glint_clock_seconds(40, 0.25);
        let body = submission.world_from_actor;
        let layer = Layer::new(&submission, Texture::None, &body, 0.25);
        assert!(layer.follows_body && layer.glint_clock);
        let moved = [
            [0.0, 0.0, 1.0, 5.0],
            [0.0, 1.0, 0.0, 3.0],
            [-1.0, 0.0, 0.0, 4.0],
        ];
        let placed = layer.placed(moved, 0.75);
        assert_eq!(placed.world_from_actor, moved);
        assert_eq!(
            placed.material.glint.time_seconds,
            glint_clock_seconds(40, 0.75)
        );
        submission.material.glint.time_seconds = 1.0;
        submission.world_from_actor[0][3] = 9.0;
        let fixed = Layer::new(&submission, Texture::None, &body, 0.25);
        assert!(!fixed.follows_body && !fixed.glint_clock);
        assert_eq!(fixed.placed(moved, 0.75), submission);
    }
}

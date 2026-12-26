//! Captures frame picks and refreshes their bounded block segments.
use super::*;
use client_interaction::block_use::FrameHits;
use gameplay::{
    block_use::{BlockPick, PickResult},
    melee::{ActorHit, Crosshair, TargetRange, classify, classify_block_hit, pick_actor},
    mining::{creative_reach, survival_reach},
};

/// Converts collision evidence into the geometry retained by a native-style frame pick.
fn block_pick(hit: &sim::BlockHit, indirect: bool) -> BlockPick {
    BlockPick {
        position: hit.block_pos,
        face: hit.face,
        point: [
            hit.hit_world.x as f32,
            hit.hit_world.y as f32,
            hit.hit_world.z as f32,
        ],
        indirect,
        overlay: hit.overlay,
    }
}

/// Widens the already rounded frame coordinates for the collision query boundary.
fn vector(value: [f32; 3]) -> sim::Vec3 {
    sim::Vec3::new(
        f64::from(value[0]),
        f64::from(value[1]),
        f64::from(value[2]),
    )
}

/// All actor and range evidence belongs to the frame that published the ray.
#[derive(Clone, Copy)]
struct PickRay {
    origin: [f32; 3],
    direction: [f32; 3],
    position: [f32; 3],
    reach: f64,
    range: TargetRange,
    actor: Option<ActorHit>,
    lifetime: Option<actor_animation::ActorLifetimeId>,
}

impl PickRay {
    /// Ordinary and liquid picks use the same classification and indirect support rules.
    fn capture(
        self,
        ray: impl FnOnce(
            sim::Vec3,
            sim::Vec3,
            f64,
            f64,
        ) -> Result<Option<sim::BlockHit>, sim::WorldQueryError>,
        support: impl FnOnce(
            sim::Vec3,
            sim::Vec3,
        ) -> Result<Option<sim::BlockHit>, sim::WorldQueryError>,
    ) -> Option<PickResult> {
        let origin = vector(self.origin);
        let direction = vector(self.direction);
        let prefix = self
            .actor
            .map_or(self.reach, |hit| self.range.block_range(hit));
        let hit = ray(origin, direction, self.reach, prefix).ok()?;
        let result = match classify_block_hit(self.actor, self.origin, hit.as_ref(), self.range) {
            Crosshair::Actor(actor) => PickResult::Actor {
                identity: self.lifetime?,
                point: actor.point,
            },
            Crosshair::Block => PickResult::Block(block_pick(hit.as_ref()?, false)),
            Crosshair::Miss => support(origin, direction)
                .ok()?
                .map_or(PickResult::Miss, |hit| {
                    PickResult::Block(block_pick(&hit, true))
                }),
        };
        Some(result.trimmed(self.position, self.reach))
    }
}

#[cfg(test)]
std::thread_local! {
    pub(super) static LIQUID_RAYS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Keeps the frame's ordinary hit and the evidence for any later liquid use.
pub(crate) fn retain_block_use_pick(
    context: BlockUseContext,
    player: Res<client_state::PlayerRuntime>,
    movement: Res<MovementTicker>,
    mut runtime: ResMut<BlockUseRuntime>,
) {
    let Some(ray) = context.origin.outbound_ray() else {
        runtime.clear_picks();
        return;
    };
    let Some(session) = context.client_world.session.as_ref() else {
        runtime.clear_picks();
        return;
    };
    let stream = &session.stream;
    if !session_world::interaction_authority::ray_is_current(
        ray,
        simulation_clock::identity::SessionGeneration::new(context.ui.session_id()),
        stream,
    ) {
        runtime.clear_picks();
        return;
    }
    let Some(state) = movement.build_action_state() else {
        runtime.unavailable_pick();
        return;
    };
    let mode = protocol_input_mode(
        context
            .input
            .snapshot()
            .map_or(semantic_input::InputMode::KeyboardMouse, |input| {
                input.input_mode
            }),
    );
    let game_mode = player.facts.player_game_mode();
    let reach = if game_mode == Some(PlayerGameMode::Creative) {
        creative_reach(mode)
    } else {
        survival_reach(mode)
    };
    let selection = gameplay::mining::verified_selection(&player);
    let mut pick_context = gameplay::interaction_authority::pick_context(
        stream.authority(),
        &context.collisions,
        game_mode,
        selection
            .as_ref()
            .map(|selection| selection.item.block_runtime_id()),
    );
    let origin = ray.origin().to_array();
    let direction = ray.direction().to_array();
    let Some(normalized) = sim::normalize_direction(direction) else {
        runtime.unavailable_pick();
        return;
    };
    let endpoint = std::array::from_fn(|axis| origin[axis] + normalized[axis] * reach as f32);
    let actor = pick_actor(
        stream.authority().pick_candidates(),
        origin,
        direction,
        reach,
    );
    let range = TargetRange::for_player(player.facts.game_mode_capabilities(), mode);
    let overlay_ids = stream.authority().decode_ids(stream.current_dimension());
    let registry = context.collisions.registry(stream.network_id_mode());
    let cached = |pick_context| {
        session_world::block_ray_cache::CachedPickWorld::new(
            &session.block_rays,
            stream,
            registry,
            bevy::ecs::change_detection::DetectChanges::last_changed(&context.collisions),
            pick_context,
            &overlay_ids,
        )
    };
    let mut query = PickRay {
        origin,
        direction,
        position: state.position,
        reach,
        range,
        actor,
        lifetime: actor.and_then(|hit| stream.authority().actor_lifetime(hit.runtime_id)),
    };
    let picks = cached(pick_context);
    let ordinary = query.capture(
        |o, d, r, p| picks.ray_prefix(o, d, r, p),
        |o, d| picks.miss_support(o, d),
    );
    let mut hits = FrameHits {
        endpoint,
        ordinary,
        liquid: None,
    };
    let authority = movement.position_authority_identity();
    // A distant actor can shorten only the ordinary ray.
    let attackable = matches!(classify(actor, None, range), Crosshair::Actor(_));
    let different_actor = actor.is_some() && !attackable;
    query.actor = actor.filter(|_| attackable);
    pick_context.liquids = true;
    if !different_actor && !picks.liquid_sensitive() {
        hits.liquid = ordinary;
    } else if ordinary.is_none() {
        // When the ordinary query failed, the alternate decides whether the frame exists.
        let picks = cached(pick_context);
        #[cfg(test)]
        LIQUID_RAYS.with(|n| n.set(n.get() + 1));
        hits.liquid = query.capture(
            |o, d, r, p| picks.ray_prefix(o, d, r, p),
            |o, d| picks.miss_support(o, d),
        );
    } else {
        // A hotbar change may consume this pick after a block edit or an actor despawn.
        let store = stream.collision_store().collision_snapshot();
        let tick = stream.collision_store().simulation_tick();
        let dimension = stream.current_dimension();
        let registry = registry.clone();
        runtime.retain_with_deferred_liquid(&context.origin, authority, hits, move || {
            use sim::CollisionWorld;
            #[cfg(test)]
            LIQUID_RAYS.with(|n| n.set(n.get() + 1));
            let world = PaletteWorld::new(&store, &registry, dimension, pick_context)
                .with_cell_overlays(&overlay_ids);
            world.begin_tick(tick);
            query.capture(
                |o, d, r, p| world.block_interaction_ray_prefix_current(o, d, r, p),
                |o, d| world.block_use_miss_support_current(o, d),
            )
        });
        return;
    }
    if ordinary.is_some() || hits.liquid.is_some() {
        runtime.retain_pick(&context.origin, authority, hits);
    } else {
        runtime.unavailable_pick();
    }
}

/// Reclips a saved observation to its old intercept, retaining eligible original hits on a miss.
pub(super) fn refresh(
    world: &PaletteWorld<'_>,
    pick: &FramePick,
    liquids: bool,
    state: &gameplay::movement::UnsentSampleView,
    reach: f64,
    authority: &client_world::WorldAuthority,
) -> Result<Option<PickResult>, sim::WorldQueryError> {
    let original = if liquids {
        pick.liquid_hit()
    } else {
        pick.hits.ordinary
    };
    let Some(original) = original else {
        return Ok(None);
    };
    let origin = vector(pick.origin.to_array());
    let mut endpoint = original
        .point()
        .map(vector)
        .unwrap_or(vector(pick.hits.endpoint));
    if matches!(original, PickResult::Actor { .. }) {
        endpoint = vector(pick.hits.endpoint);
    }
    let mut actor_alive = false;
    if let PickResult::Actor { identity, .. } = original
        && let Some(actor) = live_actor(authority, identity)
    {
        actor_alive = true;
        if let Some(point) = actor.bounding_box().and_then(|(min, max)| {
            sim::Aabb::new(vector(min), vector(max)).clip_segment_point(origin, endpoint, false)
        }) {
            endpoint = point;
        }
    }
    let hit = world.block_interaction_segment_current(origin, endpoint)?;
    Ok(Some(original.refreshed(
        hit.as_ref().map(|hit| block_pick(hit, false)),
        state.position,
        reach,
        actor_alive,
    )))
}

/// Resolves the same actor lifetime that supplied a saved hit, rejecting reused runtime IDs.
pub(super) fn live_actor(
    authority: &client_world::WorldAuthority,
    identity: actor_animation::ActorLifetimeId,
) -> Option<&client_world::ActorSnapshot> {
    (authority.actor_lifetime(identity.runtime_id) == Some(identity))
        .then(|| authority.actor(identity.runtime_id))
        .flatten()
}

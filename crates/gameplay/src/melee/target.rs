//! Actor picking and attack-target classification.
use client_world::{
    ActorSnapshot, Observed, Presented,
    game_mode_capabilities::{CREATIVE_ATTACK_REACH, GameModeCapabilities, SURVIVAL_ATTACK_REACH},
};

/// Actor-versus-block bias stays fixed when an actor overrides its pick-box inflation.
const ACTOR_PICK_RADIUS: f32 = assets::facts::entity::DEFAULT_ACTOR_PICK_RADIUS;
/// The nearest pickable actor along the crosshair ray.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ActorHit {
    pub runtime_id: u64,
    pub distance: f64,
    pub point: [f32; 3],
}

/// What an attack press resolves to.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Crosshair {
    Actor(ActorHit),
    Block,
    /// Nothing in reach, including an actor in front but beyond melee reach.
    Miss,
}

/// How far a pick ray runs and how far along it an actor may become the target.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TargetRange {
    pick: f32,
    attack: f32,
    can_attack: bool,
    /// Actors between the attack and pick ranges hide the blocks around them, except in Creative.
    far_actors_hide_blocks: bool,
}

impl TargetRange {
    /// An `attack` range of zero still finds actors in front of blocks, but never targets them.
    pub const fn new(pick: f64, attack: f64, creative: bool) -> Self {
        let can_attack = attack > 0.0;
        let attack = match (can_attack, creative) {
            (true, _) => attack,
            (false, true) => CREATIVE_ATTACK_REACH,
            (false, false) => SURVIVAL_ATTACK_REACH,
        };
        Self {
            pick: pick as f32,
            attack: attack as f32,
            can_attack,
            far_actors_hide_blocks: !creative,
        }
    }

    /// The vanilla range for `caps`, treating a player without any as Survival.
    pub fn for_player(
        caps: Option<GameModeCapabilities>,
        input_mode: protocol::PlayerInputMode,
    ) -> Self {
        let creative = caps.is_some_and(|caps| caps.creative_reach);
        let pick = if creative {
            crate::mining::creative_reach(input_mode)
        } else {
            crate::mining::survival_reach(input_mode)
        };
        let attack = caps.map_or(SURVIVAL_ATTACK_REACH, |caps| caps.attack_reach);
        Self::new(pick, attack, creative)
    }

    /// Targets actors along the whole ray.
    pub const fn uncapped(pick: f64) -> Self {
        Self::new(pick, pick, false)
    }

    /// The part of the ray whose blocks can still change the target when `actor` is the nearest
    /// actor.
    pub fn block_range(self, actor: ActorHit) -> f64 {
        let occlusion = actor.distance as f32 + ACTOR_PICK_RADIUS;
        let settled = occlusion < self.attack
            || (self.far_actors_hide_blocks && actor.distance as f32 > self.attack);
        f64::from(if settled {
            occlusion.min(self.pick)
        } else {
            self.pick
        })
    }
}

/// Nearest actor with an inflated hitbox the ray enters within `reach`.
pub fn pick_actor<'a>(
    actors: impl Iterator<Item = &'a ActorSnapshot>,
    origin: [f32; 3],
    direction: [f32; 3],
    reach: f64,
) -> Option<ActorHit> {
    pick_actor_by(
        actors,
        ActorSnapshot::pick_hit_boxes,
        origin,
        direction,
        reach,
    )
}

/// Picks current simulation boxes, consulting passenger relationships only on ray hits.
pub fn pick_world_actor(
    world: &client_world::WorldAuthority,
    origin: [f32; 3],
    direction: [f32; 3],
    reach: f64,
) -> Option<ActorHit> {
    pick_observed_actors(
        world
            .remote_actors()
            .map(|actor| (actor, world.pick_hit_boxes(actor))),
        |actor| world.ride_allows_pick(actor),
        origin,
        direction,
        reach,
    )
}

/// Returns the nearest actor's persistent pick ID when it wins the current actor/block ray.
pub fn actor_pick_unique_id(
    world: &client_world::WorldAuthority,
    origin: [f32; 3],
    direction: [f32; 3],
    range: TargetRange,
    block_distance: Option<f64>,
) -> Option<i64> {
    let actor = pick_world_actor(world, origin, direction, f64::from(range.pick));
    let Crosshair::Actor(hit) = classify(actor, block_distance, range) else {
        return None;
    };
    Some(world.actor(hit.runtime_id)?.unique_id)
}

/// [`pick_actor`] against the `(min, max)` boxes `hit_boxes` observed for each actor; the
/// first intersecting box in server order within reach supplies each actor's hit.
///
/// ```
/// use client_world::ActorSnapshot;
/// fn pick(actor: &ActorSnapshot) {
///     let boxes = |actor: &'_ ActorSnapshot| actor.pick_hit_boxes().collect::<Vec<_>>();
///     gameplay::melee::pick_actor_by([actor].into_iter(), boxes, [0.0; 3], [1.0; 3], 3.0);
/// }
/// ```
///
/// Smoothed boxes do not compile:
///
/// ```compile_fail
/// use client_world::ActorSnapshot;
/// fn pick(actor: &ActorSnapshot) {
///     let feet = actor.interpolated_position(0.5).unwrap();
///     let boxes = |actor: &'_ ActorSnapshot| actor.hit_boxes_at(feet).collect::<Vec<_>>();
///     gameplay::melee::pick_actor_by([actor].into_iter(), boxes, [0.0; 3], [1.0; 3], 3.0);
/// }
/// ```
pub fn pick_actor_by<'a, Boxes>(
    actors: impl Iterator<Item = &'a ActorSnapshot>,
    hit_boxes: impl Fn(&'a ActorSnapshot) -> Boxes,
    origin: [f32; 3],
    direction: [f32; 3],
    reach: f64,
) -> Option<ActorHit>
where
    Boxes: IntoIterator<Item = Observed<([f32; 3], [f32; 3])>>,
{
    pick_placed_actor(
        actors,
        |actor| hit_boxes(actor).into_iter().map(Observed::into_inner),
        origin,
        direction,
        reach,
    )
}

/// [`pick_actor_by`] against smoothed boxes, for client-only views such as the spectator camera.
/// The hit stays marked because no packet may carry it.
pub fn pick_presented_actor<'a, Boxes>(
    actors: impl Iterator<Item = &'a ActorSnapshot>,
    hit_boxes: impl Fn(&'a ActorSnapshot) -> Boxes,
    origin: [f32; 3],
    direction: [f32; 3],
    reach: f64,
) -> Option<Presented<ActorHit>>
where
    Boxes: IntoIterator<Item = Presented<([f32; 3], [f32; 3])>>,
{
    pick_placed_actor(
        actors,
        |actor| hit_boxes(actor).into_iter().map(Presented::into_inner),
        origin,
        direction,
        reach,
    )
    .map(Presented::new)
}

/// Shared pick arithmetic; callers outside this module go through a timing-marked wrapper.
pub(super) fn pick_placed_actor<'a, Boxes>(
    actors: impl Iterator<Item = &'a ActorSnapshot>,
    hit_boxes: impl Fn(&'a ActorSnapshot) -> Boxes,
    origin: [f32; 3],
    direction: [f32; 3],
    reach: f64,
) -> Option<ActorHit>
where
    Boxes: IntoIterator<Item = ([f32; 3], [f32; 3])>,
{
    nearest_intercept(
        actors.filter(|actor| can_pick(actor, origin)).map(|actor| {
            (
                actor.runtime_id,
                actor.entity_fact.pick_radius,
                hit_boxes(actor),
            )
        }),
        Some,
        origin,
        direction,
        reach,
    )
}

/// Picks ordered simulation boxes already paired with their actor. Only geometric hits need
/// live admission checks. Rejected hits never occlude a later eligible actor.
pub fn pick_observed_actors<'a, Boxes>(
    actors: impl Iterator<Item = (&'a ActorSnapshot, Boxes)>,
    eligible: impl Fn(&ActorSnapshot) -> bool,
    origin: [f32; 3],
    direction: [f32; 3],
    reach: f64,
) -> Option<ActorHit>
where
    Boxes: IntoIterator<Item = Observed<([f32; 3], [f32; 3])>>,
{
    pick_observed_geometry(
        actors.map(|(actor, boxes)| (actor, actor.entity_fact.pick_radius, boxes)),
        Some,
        eligible,
        origin,
        direction,
        reach,
    )
}

/// Clips ordered simulation boxes with current pick radii before looking up live actors.
/// Callers retaining geometry across mutations must refresh the radii before using this path.
pub fn pick_observed_geometry<'a, Id, Boxes>(
    actors: impl Iterator<Item = (Id, f32, Boxes)>,
    lookup: impl Fn(Id) -> Option<&'a ActorSnapshot>,
    eligible: impl Fn(&ActorSnapshot) -> bool,
    origin: [f32; 3],
    direction: [f32; 3],
    reach: f64,
) -> Option<ActorHit>
where
    Boxes: IntoIterator<Item = Observed<([f32; 3], [f32; 3])>>,
{
    nearest_intercept(
        actors.map(|(id, radius, boxes)| (id, radius, boxes.into_iter().map(Observed::into_inner))),
        |id| {
            let actor = lookup(id)?;
            (can_pick(actor, origin) && eligible(actor)).then_some(actor.runtime_id)
        },
        origin,
        direction,
        reach,
    )
}

/// Inside exclusions use the current collision body even when the hit boxes are from a saved frame.
fn can_pick(actor: &ActorSnapshot, origin: [f32; 3]) -> bool {
    actor_is_pickable(actor)
        && !(actor.is_unpickable_from_inside()
            && actor.bounding_box().is_some_and(|(min, max)| {
                (0..3).all(|axis| (min[axis]..=max[axis]).contains(&origin[axis]))
            }))
}

/// Uses the first intersected box per actor and keeps actor order on equal squared distances.
fn nearest_intercept<Id, Boxes>(
    actors: impl Iterator<Item = (Id, f32, Boxes)>,
    admit: impl Fn(Id) -> Option<u64>,
    origin: [f32; 3],
    direction: [f32; 3],
    reach: f64,
) -> Option<ActorHit>
where
    Boxes: IntoIterator<Item = ([f32; 3], [f32; 3])>,
{
    if !reach.is_finite() || reach < 0.0 {
        return None;
    }
    let direction = sim::normalize_direction(direction)?;
    let end = std::array::from_fn(|axis| origin[axis] + direction[axis] * reach as f32);
    let bounds = segment_bounds(origin, end);
    actors
        .filter_map(|(id, radius, boxes)| {
            let (point, _) = pick_box_normalized(boxes, radius, origin, end, bounds)?;
            let runtime_id = admit(id)?;
            let distance_squared = pick_distance_squared(origin, point);
            Some((runtime_id, point, distance_squared))
        })
        .min_by(|(_, _, left), (_, _, right)| left.total_cmp(right))
        .map(|(runtime_id, point, squared)| ActorHit {
            runtime_id,
            point,
            distance: f64::from(squared.sqrt()),
        })
}

/// Measures an unclamped world-space block intercept with actor occlusion rounding.
pub fn block_pick_distance(origin: [f32; 3], point: [f32; 3]) -> f64 {
    f64::from(pick_distance(origin, point))
}

/// Measures a pick intercept using single-precision offsets, products and square root.
pub fn pick_distance(origin: [f32; 3], point: [f32; 3]) -> f32 {
    pick_distance_squared(origin, point).sqrt()
}

/// Keeps nearest-hit ordering precise when distinct squared distances share a rounded root.
fn pick_distance_squared(origin: [f32; 3], point: [f32; 3]) -> f32 {
    let [x, y, z] = std::array::from_fn(|axis| point[axis] - origin[axis]);
    z * z + y * y + x * x
}

/// Trims an ordinary actor intercept against the camera actor's position captured with its frame.
/// The broader pick range is separate from melee admission along the presented ray.
pub fn trim_actor_pick(crosshair: Crosshair, position: [f32; 3], pick_range: f64) -> Crosshair {
    if let Crosshair::Actor(hit) = crosshair
        && (pick_range as f32) * (pick_range as f32) < pick_distance_squared(position, hit.point)
    {
        Crosshair::Miss
    } else {
        crosshair
    }
}

/// Reads the admitted obstruction disposition independently from picking.
pub fn obstructs_placement(actor: &ActorSnapshot) -> bool {
    matches!(actor.kind, protocol::ActorKind::Player { .. })
        || actor.interaction_traits.obstructs_placement() == Some(true)
}

/// Whether attack picking admits this actor; only a resolved non-pickable class is excluded,
/// so unresolved custom identities keep their collision box or server hitboxes.
pub fn actor_is_pickable(actor: &ActorSnapshot) -> bool {
    match &actor.kind {
        protocol::ActorKind::Player { .. } => true,
        protocol::ActorKind::Entity { .. } => actor.interaction_traits.pickable() != Some(false),
    }
}

/// Distance along a unit `direction` at which the ray enters the box; zero from inside.
pub fn ray_box_entry(
    origin: [f64; 3],
    direction: [f64; 3],
    min: [f64; 3],
    max: [f64; 3],
) -> Option<f64> {
    let mut near = 0.0_f64;
    let mut far = f64::INFINITY;
    for axis in 0..3 {
        if direction[axis].abs() < f64::EPSILON {
            if origin[axis] < min[axis] || origin[axis] > max[axis] {
                return None;
            }
            continue;
        }
        let first = (min[axis] - origin[axis]) / direction[axis];
        let second = (max[axis] - origin[axis]) / direction[axis];
        near = near.max(first.min(second));
        far = far.min(first.max(second));
        if near > far {
            return None;
        }
    }
    Some(near)
}

/// Resolves actor occlusion from the rounded world intercept, ignoring cached ray distance.
pub fn classify_block_hit(
    actor: Option<ActorHit>,
    origin: [f32; 3],
    block: Option<&sim::BlockHit>,
    range: TargetRange,
) -> Crosshair {
    let distance = block.map(|hit| {
        block_pick_distance(
            origin,
            [
                hit.hit_world.x as f32,
                hit.hit_world.y as f32,
                hit.hit_world.z as f32,
            ],
        )
    });
    classify(actor, distance, range)
}

/// Resolves the press target from the nearest actor and block along the ray.
///
/// An actor wins only when clearly in front of the block and within attack range. Outside
/// Creative, an actor beyond that range leaves no target even when a block is nearer, unless the
/// block itself is within attack range.
pub fn classify(
    actor: Option<ActorHit>,
    block_distance: Option<f64>,
    range: TargetRange,
) -> Crosshair {
    let open = block_distance.map_or(range.pick, |distance| distance as f32);
    let hidden = range.far_actors_hide_blocks && open > range.attack;
    match actor {
        Some(hit) if hidden && hit.distance as f32 > range.attack => Crosshair::Miss,
        Some(hit) if hit.distance as f32 + ACTOR_PICK_RADIUS < open.min(range.attack) => {
            if range.can_attack {
                Crosshair::Actor(hit)
            } else {
                Crosshair::Miss
            }
        }
        _ if block_distance.is_some() => Crosshair::Block,
        _ => Crosshair::Miss,
    }
}

#[cfg(test)]
#[path = "target_tests.rs"]
mod tests;

/// A clipped point together with the inflated bounds that supplied it.
pub type PickBoxHit = ([f32; 3], ([f32; 3], [f32; 3]));

/// Returns the first intersected inflated box and its point using the ordinary pick arithmetic.
pub fn pick_box(
    boxes: impl IntoIterator<Item = Observed<([f32; 3], [f32; 3])>>,
    radius: f32,
    origin: [f32; 3],
    direction: [f32; 3],
    reach: f64,
) -> Option<PickBoxHit> {
    let boxes = boxes.into_iter().map(Observed::into_inner);
    pick_placed_box(boxes, radius, origin, direction, reach)
}

/// [`pick_box`] without the timing marker.
fn pick_placed_box(
    boxes: impl IntoIterator<Item = ([f32; 3], [f32; 3])>,
    radius: f32,
    origin: [f32; 3],
    direction: [f32; 3],
    reach: f64,
) -> Option<PickBoxHit> {
    let direction = sim::normalize_direction(direction)?;
    let end = std::array::from_fn(|axis| origin[axis] + direction[axis] * reach as f32);
    pick_box_normalized(boxes, radius, origin, end, segment_bounds(origin, end))
}

/// Conservative per-axis extent for the float clipper. A rounded face fraction can reach
/// one just beyond the endpoint, so reject only separations larger than twice the travel.
fn segment_bounds(origin: [f32; 3], end: [f32; 3]) -> [[f32; 2]; 3] {
    std::array::from_fn(|i| {
        let extent = (end[i] - origin[i]).abs() * 2.0;
        [origin[i] - extent, origin[i] + extent]
    })
}

/// Clips a normalized pick segment against ordered boxes after single-precision inflation.
fn pick_box_normalized(
    boxes: impl IntoIterator<Item = ([f32; 3], [f32; 3])>,
    radius: f32,
    origin: [f32; 3],
    end: [f32; 3],
    bounds: [[f32; 2]; 3],
) -> Option<PickBoxHit> {
    boxes.into_iter().find_map(|(min, max)| {
        let min = min.map(|axis| axis - radius);
        let max = max.map(|axis| axis + radius);
        if (0..3).any(|i| max[i] < bounds[i][0] || min[i] > bounds[i][1]) {
            return None;
        }
        let vector = |point: [f32; 3]| {
            sim::Vec3::new(
                f64::from(point[0]),
                f64::from(point[1]),
                f64::from(point[2]),
            )
        };
        let point = sim::Aabb::new(vector(min), vector(max)).clip_segment_point(
            vector(origin),
            vector(end),
            true,
        )?;
        Some(([point.x as f32, point.y as f32, point.z as f32], (min, max)))
    })
}

//! A deterministic world mixing every block whose pick reads more than its own cell.

use assets::block_shapes::{
    CompiledBlockShapes, OutlineContext, PISTON_DIRECTIONS, PickContext, PickRule,
    SelectionContext, ShapeBox, ShapeFlags,
};
use world::{
    BlockEntityKey, BlockEntityNbt, BlockIds, BlockUpdate, ChunkStore, NbtCompound, NbtValue,
    SubChunkKey, block_state_identity::state_identity,
};

use crate::{
    Aabb, CollisionIdSpace, CollisionRegistry, CollisionRegistryIdentity, DoorFacing, DoorState,
    FlowBlockFacts, Vec3,
};

const UNIT: ShapeBox = ShapeBox::new([0.0; 3], [1.0; 3]);
const CUBE: u32 = 1;
const WATER: u32 = 5;
const PISTON_ARM: u32 = 10;
const PISTON: u32 = 16;
const MOVING: u32 = 22;
const CARRIED: u32 = 23;
const OVERLAY_HOST: u32 = 24;
const PLATE: u32 = 25;
const UNREGISTERED: u32 = 31;
/// Blocks scattered over the terrain; the rest come with the actors or neighbours they need.
const SCATTERED: [u32; 14] = [1, 1, 2, 3, 4, 5, 6, 7, 8, 9, 26, 27, 28, 29];

/// Reproducible pseudo-random numbers.
pub(super) struct Random(pub(super) u64);

impl Random {
    pub(super) fn below(&mut self, bound: u32) -> u32 {
        self.0 = self
            .0
            .wrapping_mul(0x5851_f42d_4c95_7f2d)
            .wrapping_add(0x1405_7b7e_f767_814f);
        ((self.0 >> 33) % u64::from(bound)) as u32
    }

    /// A value in `[-extent, extent]` on a grid of `1 / steps`.
    fn within(&mut self, extent: i32, steps: i32) -> f64 {
        let cells = (2 * extent * steps + 1) as u32;
        f64::from(self.below(cells) as i32 - extent * steps) / f64::from(steps)
    }
}

pub(super) struct Scene {
    pub(super) store: ChunkStore,
    pub(super) registry: CollisionRegistry,
    space: CollisionIdSpace,
}

impl Scene {
    /// Loads every column but one, leaving one section of another unloaded, then fills them.
    pub(super) fn new(space: CollisionIdSpace, random: &mut Random) -> Self {
        let mut scene = Self {
            store: ChunkStore::new(),
            registry: registry(space),
            space,
        };
        for x in -2..=1 {
            for y in -2..=1 {
                for z in -2..=1 {
                    if (x, z) == (1, 1) || (x, y, z) == (1, 0, -2) {
                        continue;
                    }
                    let key = SubChunkKey::new(0, x, y, z);
                    scene.store.apply_request_mode_air(key).unwrap();
                    scene.store.mark_sub_chunk_loaded(key).unwrap();
                }
            }
        }
        for _ in 0..9_000 {
            scene.edit(random);
        }
        scene
    }

    /// Any cell of the scene, loaded or not.
    fn position(random: &mut Random) -> [i32; 3] {
        [(); 3].map(|()| random.below(64) as i32 - 32)
    }

    /// Changes one random cell to a block, air or an actor-driven structure.
    pub(super) fn edit(&mut self, random: &mut Random) {
        let position = Self::position(random);
        // One section stays free of palette storage and one column of edits.
        if position.map(|axis| axis >> 4) == [-1, 1, -1] {
            return;
        }
        match random.below(40) {
            0 => self.place_piston(position, random),
            1 => self.place_moving_block(position, random),
            2 => self.place_overlays(position, random),
            3..8 => self.set(position, 0, 0),
            _ => {
                let id = SCATTERED[random.below(SCATTERED.len() as u32) as usize];
                self.set(position, 0, id);
                if random.below(6) == 0 {
                    self.set(position, 1, WATER);
                }
            }
        }
    }

    /// Changes one random cell to a block the registry does not know.
    pub(super) fn place_unregistered(&mut self, random: &mut Random) {
        self.set(Self::position(random), 0, UNREGISTERED);
    }

    fn loaded(&self, [x, y, z]: [i32; 3]) -> bool {
        self.store
            .is_sub_chunk_loaded(SubChunkKey::new(0, x >> 4, y >> 4, z >> 4))
    }

    fn set(&mut self, position: [i32; 3], layer: u8, id: u32) {
        if !self.loaded(position) {
            return;
        }
        let [x, y, z] = position;
        let local = position.map(|axis| axis.rem_euclid(16) as u8);
        self.store
            .update_block(
                SubChunkKey::new(0, x >> 4, y >> 4, z >> 4),
                BlockUpdate::new(
                    local[0],
                    local[1],
                    local[2],
                    u32::from(layer),
                    runtime_id(self.space, id),
                ),
                runtime_id(self.space, 0),
            )
            .unwrap();
    }

    fn set_actor(&mut self, position: [i32; 3], root: &NbtCompound) {
        if !self.loaded(position) {
            return;
        }
        let actor = BlockEntityNbt::decode_prefix(&root.encode_root().unwrap())
            .unwrap()
            .0;
        let [x, y, z] = position;
        self.store
            .commit_block_entity_update(BlockEntityKey::new(0, x, y, z), actor)
            .unwrap();
    }

    fn place_piston(&mut self, position: [i32; 3], random: &mut Random) {
        let facing = random.below(6);
        let direction = PISTON_DIRECTIONS[facing as usize];
        let arm = std::array::from_fn(|axis| position[axis] + direction[axis]);
        self.set(position, 0, PISTON + facing);
        self.set(arm, 0, PISTON_ARM + facing);
        let mut root = NbtCompound::default();
        root.insert("id", NbtValue::String("PistonArm".into()));
        root.insert("State", NbtValue::Byte(random.below(4) as i8));
        self.set_actor(position, &root);
    }

    fn place_moving_block(&mut self, position: [i32; 3], random: &mut Random) {
        let facing = random.below(6);
        let direction = PISTON_DIRECTIONS[facing as usize];
        let piston: [i32; 3] = std::array::from_fn(|axis| position[axis] - 2 * direction[axis]);
        self.set(position, 0, MOVING);
        self.set(piston, 0, PISTON + facing);
        let mut root = NbtCompound::default();
        root.insert("id", NbtValue::String("PistonArm".into()));
        root.insert("State", NbtValue::Byte(random.below(4) as i8));
        self.set_actor(piston, &root);
        let mut root = NbtCompound::default();
        root.insert("id", NbtValue::String("MovingBlock".into()));
        root.insert("movingBlock", named_block("minecraft:carried"));
        root.insert("expanding", NbtValue::Byte(random.below(2) as i8));
        for (key, value) in ["pistonPosX", "pistonPosY", "pistonPosZ"]
            .into_iter()
            .zip(piston)
        {
            root.insert(key, NbtValue::Int(value));
        }
        self.set_actor(position, &root);
    }

    fn place_overlays(&mut self, position: [i32; 3], random: &mut Random) {
        self.set(position, 0, OVERLAY_HOST);
        let overlays = (0..random.below(4) as i8)
            .map(|slot| {
                let mut entry = NbtCompound::default();
                entry.insert("slot", NbtValue::Byte(slot));
                entry.insert("face", NbtValue::Byte(random.below(6) as i8));
                entry.insert("block", named_block("probe:plate"));
                NbtValue::Compound(entry)
            })
            .collect();
        let mut root = NbtCompound::default();
        root.insert("id", NbtValue::String("CinnabarOverlays".into()));
        root.insert("host", named_block("probe:host"));
        root.insert("overlays", NbtValue::List(overlays));
        self.set_actor(position, &root);
    }
}

fn named_block(name: &str) -> NbtValue {
    let mut block = NbtCompound::default();
    block.insert("name", NbtValue::String(name.into()));
    block.insert("states", NbtValue::Compound(NbtCompound::default()));
    NbtValue::Compound(block)
}

/// Resolves the overlay host and plate in the scene's id space.
#[derive(Clone, Copy)]
pub(super) struct SceneIds(pub(super) CollisionIdSpace);

impl BlockIds for SceneIds {
    fn air(&self) -> u32 {
        runtime_id(self.0, 0)
    }

    fn resolve(&self, network_id: u32) -> u32 {
        network_id
    }

    fn resolve_persistent(&self, entry: &NbtCompound) -> u32 {
        runtime_id(
            self.0,
            match entry.string("name") {
                Some("probe:host") => OVERLAY_HOST,
                Some("probe:plate") => PLATE,
                _ => 0,
            },
        )
    }
}

/// Spreads ids over the whole range in the hashed space.
fn runtime_id(space: CollisionIdSpace, id: u32) -> u32 {
    match space {
        CollisionIdSpace::Sequential => id,
        CollisionIdSpace::Hashed => id.wrapping_mul(0x9e37_79b1) ^ 0x51ab_03c7,
    }
}

/// Every pick context a session can hold.
pub(super) fn context(random: &mut Random) -> PickContext {
    PickContext {
        creative: random.below(2) == 0,
        liquids: random.below(2) == 0,
        holding_light: random.below(2) == 0,
    }
}

/// One ray, often starting on a block plane, following an axis or crossing block corners.
pub(super) fn ray(random: &mut Random) -> (Vec3, Vec3, f64) {
    let steps = [1, 2, 16, 4096][random.below(4) as usize];
    let origin = Vec3::new(
        random.within(29, steps),
        random.within(29, steps),
        random.within(29, steps),
    );
    let steps = [1, 1, 8, 4096][random.below(4) as usize];
    let mut direction = Vec3::ZERO;
    while direction == Vec3::ZERO {
        direction = Vec3::new(
            random.within(1, steps),
            random.within(1, steps),
            random.within(1, steps),
        );
    }
    let reach = [3.0, f64::from(5.7_f32), 12.0, 48.0][random.below(4) as usize];
    (origin, direction, reach)
}

fn registry(space: CollisionIdSpace) -> CollisionRegistry {
    let mut registry = CollisionRegistry::with_identity(CollisionRegistryIdentity {
        protocol: 2259,
        id_space: space,
        preg_sha256: [5; 32],
    });
    let id = |id| runtime_id(space, id);
    let half = ShapeBox::new([0.0; 3], [1.0, 0.5, 1.0]);
    let post = ShapeBox::new([0.375, 0.0, 0.375], [0.625, 1.5, 0.625]);
    let step = ShapeBox::new([0.5, 0.5, 0.0], [1.0; 3]);
    let plant = ShapeBox::new([0.1, 0.0, 0.1], [0.9, 0.8, 0.9]);
    let ceiling = ShapeBox::new([0.0, 0.9375, 0.0], [1.0; 3]);
    let floor = ShapeBox::new([0.0; 3], [1.0, 0.0625, 1.0]);
    let pane = ShapeBox::new([0.375, 0.0, 0.0], [0.625, 1.0, 1.0]);
    let turned_pane = ShapeBox::new([0.0, 0.0, 0.375], [1.0, 1.0, 0.625]);
    let support = ShapeFlags::VINE_SUPPORT | ShapeFlags::FULL_TOP_SUPPORT;
    let mut add = |block: u32, rule, flags, context, selection: &[ShapeBox], other: &[ShapeBox]| {
        let facing = match block {
            PISTON_ARM..PISTON => Some((block - PISTON_ARM) as u8),
            PISTON..MOVING => Some((block - PISTON) as u8),
            _ => None,
        };
        let shapes = CompiledBlockShapes {
            state_identity: if block == CARRIED {
                state_identity("minecraft:carried", [])
            } else {
                [block as u8; 32]
            },
            actor_facing: facing,
            actor_visual: (block == CARRIED).then_some(UNIT),
            selection: selection.into(),
            selection_context: context,
            contextual_selection: other.into(),
            outline: None,
            connected_outline: None,
            outline_context: OutlineContext::Static,
            pick_rule: rule,
            flags,
            door: None,
            flow: None,
            tags: Box::new([]),
        };
        registry.register(id(block), []).unwrap();
        assert!(registry.set_compiled_selection(id(block), &shapes));
    };
    let (always, none, plain) = (
        PickRule::Always,
        ShapeFlags::empty(),
        SelectionContext::Static,
    );
    add(0, PickRule::Never, none, plain, &[], &[]);
    add(CUBE, always, support, plain, &[UNIT], &[]);
    add(2, always, none, plain, &[half], &[]);
    add(3, always, none, plain, &[post], &[]);
    add(4, always, support, plain, &[half, step], &[]);
    add(WATER, PickRule::LiquidSource, none, plain, &[UNIT], &[]);
    add(6, PickRule::Liquid, none, plain, &[UNIT], &[]);
    let vine = SelectionContext::VineSupport;
    add(7, always, none, vine, &[], &[ceiling, floor, UNIT]);
    let scaffold = SelectionContext::ScaffoldSupport;
    add(8, always, none, scaffold, &[ceiling], &[ceiling, floor]);
    let portal = (ShapeFlags::PORTAL, SelectionContext::PortalAxis);
    add(9, always, portal.0, portal.1, &[pane], &[turned_pane]);
    for facing in 0..6 {
        let arm = SelectionContext::PistonArm;
        add(PISTON_ARM + facing, always, none, arm, &[half, post], &[]);
        add(PISTON + facing, always, none, plain, &[UNIT], &[]);
    }
    let moving = SelectionContext::MovingBlock;
    add(MOVING, always, none, moving, &[], &[]);
    add(CARRIED, always, none, plain, &[UNIT], &[]);
    add(OVERLAY_HOST, always, none, plain, &[post], &[]);
    let plate = ShapeBox::new([0.0; 3], [1.0, 1.0, 0.125]);
    add(PLATE, always, none, plain, &[plate], &[]);
    add(26, always, none, plain, &[plant], &[]);
    add(28, PickRule::Creative, none, plain, &[UNIT], &[]);
    add(29, PickRule::HeldLight, none, plain, &[UNIT], &[]);
    let grass = block_transform::random_offset::BAMBOO;
    assert!(registry.set_random_offset(id(26), grass));
    for (block, depth) in [(WATER, 0), (6, 3)] {
        registry.set_flow_facts(
            id(block),
            FlowBlockFacts {
                blocks_motion: false,
                is_solid: false,
                blocked_faces: 0,
                allowed_faces: 63,
                stairs: false,
                liquid_depth: Some(depth),
            },
        );
    }
    let slab = Aabb::new(Vec3::ZERO, Vec3::new(1.0, 1.0, 0.1875));
    registry.register(id(27), [slab]).unwrap();
    registry.set_door_state(
        id(27),
        DoorState {
            family: [27; 32],
            facing: DoorFacing::North,
            upper: false,
            open: false,
            hinge_right: false,
        },
    );
    registry.set_air_runtime_id(id(0));
    registry
}

//! An FFA crowd in full worn armor beside a repeating HUD: the main thread's steady fight work.

use super::*;
use crate::{
    semantic_controls::SemanticInputRuntime,
    tests::{
        actor_frame_allocations::{actor_frame, frame_clock},
        menu_scene::fight_hud::{WARM_FRAMES, assert_hud_drawn, fight_hud_frame, insert_fight_hud},
    },
};
use protocol::{MovePlayerEvent, PLAYER_NETWORK_OFFSET};
use serde_json::{Value, json};

const PLAYERS: u64 = 32;
/// Leaves the local player's runtime ID free.
const FIRST_PLAYER: u64 = 100;
/// Rendered 60 Hz frames per game tick.
const FRAMES_PER_TICK: u64 = 3;
/// Each player's sideways offset by game tick, repeating.
const STRAFE: [f32; 4] = [0.0, 0.2, 0.4, 0.2];
/// The armor slots, which come before the held attachable.
const WORN: usize = 4;

/// Reshapes the fixture armor as stock armor is authored: an always playing offset clip, a texture
/// that gives way to a trim, and a second definition that only players select.
fn stock_shaped_armor() -> Files {
    let mut files = equipment_files(false, true);
    let mut animations = serde_json::Map::new();
    for piece in &PIECES[..WORN] {
        let path = format!("attachables/{}.json", piece.name);
        let (_, bytes) = files
            .iter_mut()
            .find(|(candidate, _)| **candidate == *path)
            .unwrap();
        let mut definition: Value = serde_json::from_slice(bytes).unwrap();
        let animation = format!("animation.fixture.{}.offset", piece.name);
        let description = &mut definition["minecraft:attachable"]["description"];
        description["scripts"] = json!({"animate": ["offset"]});
        description["animations"] = json!({"offset": animation});
        description["render_controllers"] = json!(["controller.render.fixture_armor"]);
        *bytes = serde_json::to_vec(&definition).unwrap();
        let description = &mut definition["minecraft:attachable"]["description"];
        description["identifier"] = format!("{}.player", piece.identifier()).into();
        description["item"] =
            json!({(piece.identifier()): "query.owner_identifier == 'minecraft:player'"});
        files.push((
            format!("attachables/{}.player.json", piece.name).into(),
            serde_json::to_vec(&definition).unwrap(),
        ));
        let offset = format!(
            "query.get_root_locator_offset('armor_offset.{}', 0)",
            piece.name
        );
        animations.insert(
            animation,
            json!({"loop": true, "bones": {(piece.bone): {"position": [offset, 0, 0]}}}),
        );
    }
    for (path, document) in [
        (
            "animations/armor.json",
            json!({"format_version": "1.8.0", "animations": animations}),
        ),
        (
            "render_controllers/armor.json",
            json!({"format_version": "1.8.0", "render_controllers": {
                "controller.render.fixture_armor": {
                    "geometry": "Geometry.default",
                    "materials": [{"*": "Material.default"}],
                    "textures": ["variable.has_trim ? variable.trim_path : Texture.default"]
                }
            }}),
        ),
    ] {
        files.push((path.into(), serde_json::to_vec(&document).unwrap()));
    }
    files
}

/// Where a player stands before strafing: rows of eight in front of the camera.
fn post(index: u64) -> [f32; 3] {
    [
        (index % 8) as f32 * 2.0 - 7.0,
        64.0,
        (index / 8) as f32 * 2.0,
    ]
}

/// The crowd's live world, input and clock.
struct Fight {
    session: Session,
    router: SemanticInputRuntime,
    clock: web_time::Instant,
    frames: u64,
}

impl Fight {
    /// Spawns every player in full armor with a held item.
    fn new() -> Self {
        let mut session = Session::with_equipment(stock_shaped_armor());
        insert_fight_hud(&mut session.world);
        for index in 0..PLAYERS {
            let runtime_id = FIRST_PLAYER + index;
            session.spawn(runtime_id, post(index));
            let armor = std::array::from_fn(|slot| PIECES[slot].network_id());
            session.submit(packets::equipment(
                runtime_id,
                armor,
                [SPRITE_NETWORK_ID, 0],
            ));
        }
        let clock = frame_clock(&session.world);
        Self {
            session,
            router: SemanticInputRuntime::default(),
            clock,
            frames: 0,
        }
    }

    /// Runs one frame, moving and turning every player on each game tick; whether the HUD built.
    fn frame(&mut self) -> bool {
        if self.frames.is_multiple_of(FRAMES_PER_TICK) {
            let tick = self.frames / FRAMES_PER_TICK + 1;
            let strafe = STRAFE[tick as usize % STRAFE.len()];
            let yaw = strafe * 100.0;
            self.session.submit((0..PLAYERS).map(|index| {
                let [x, y, z] = post(index);
                WorldEvent::MovePlayer(MovePlayerEvent {
                    runtime_id: FIRST_PLAYER + index,
                    position: [x + strafe, y + PLAYER_NETWORK_OFFSET, z],
                    yaw,
                    head_yaw: yaw,
                    on_ground: true,
                    source_tick: tick,
                    ..Default::default()
                })
            }));
        }
        self.frames += 1;
        actor_frame(&mut self.session.world, &mut self.clock);
        fight_hud_frame(&mut self.session.world, &mut self.router)
    }

    /// Runs frames up to the start of a strafe cycle, so every measurement counts the same ones.
    fn finish_cycle(&mut self) {
        let cycle = FRAMES_PER_TICK * STRAFE.len() as u64;
        self.frame();
        while !self.frames.is_multiple_of(cycle) {
            self.frame();
        }
    }

    /// Whether the last frame drew every player's cape and each armor piece.
    fn everyone_dressed(&mut self) -> bool {
        let frame = self.session.world.resource::<ActorRenderFrame>().clone();
        let draws = self.session.prepare.prepare(&frame);
        let all = |worn: &dyn Fn(&PreparedEquipmentDraw) -> bool| {
            draws.iter().filter(|draw| worn(draw)).count() == PLAYERS as usize
        };
        all(&|draw| {
            draw.identity.layer == client_presentation::presentation::cape::ACTOR_LAYER_CAPE
        }) && PIECES[..WORN]
            .iter()
            .all(|piece| all(&|draw| draw.page != 0 && pixel(&frame, draw) == piece.color(false)))
    }
}

/// Sixty 60 Hz frames of 32 strafing players in unchanged armor, from movement packets through
/// actor preparation and publication, with the HUD's input, preparation and publication.
#[test]
fn instruction_budget_ffa_crowd_frames() {
    // Another test's catalog change would make the emote wheel refill its slots.
    let _catalog = cosmetics::test_support::playback_catalog();
    let mut fight = Fight::new();
    // The global pool prepares skins and capes, so both must land before the pool below is entered.
    fight
        .session
        .world
        .resource_mut::<ClientWorld>()
        .stream_mut()
        .unwrap()
        .prepare_actor_appearance_fixture();
    for _ in 0..WARM_FRAMES {
        fight.frame();
    }
    test_time::eventually("the crowd's armor and HUD settle", || {
        !fight.frame() && fight.everyone_dressed()
    });
    // The test thread is the only Rayon worker, so Callgrind counts every rig's animation.
    let serial = rayon::ThreadPoolBuilder::new()
        .num_threads(1)
        .use_current_thread()
        .build()
        .unwrap();
    // Move `fight` into `serial` so its drop (which spawns skin-queue cleanup onto Rayon) runs
    // before `serial` terminates the current thread's pinned registry, even on unwind.
    serial.install(move || {
        assert_eq!(rayon::current_num_threads(), 1);
        fight.finish_cycle();
        let built = test_instructions::count(|| (0..60).filter(|_| fight.frame()).count());
        assert_eq!(built, 0, "steady frames built the HUD");
        assert!(fight.everyone_dressed());
        assert_hud_drawn(&fight.session.world);
    });
    while serial.yield_local() == Some(rayon::Yield::Executed) {}
}

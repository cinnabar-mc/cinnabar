//! One script through a whole session: movement, building, inventory, forms, a dimension
//! change, a respawn and a server transfer, against two `tools/localserver` processes.

use super::*;
use developer_control::protocol::{
    ClickButton, Condition, FormAnswer, InventoryClick, InventoryContainer, Look,
};
use serde_json::json;
use std::{
    io::{BufRead, BufReader},
    net::TcpListener,
    process::Stdio,
};

/// Client ticks any one step may take.
const STEP_TICKS: u32 = 600;
/// Ticks after which a prediction the server refused would have been corrected.
const SETTLE_TICKS: u32 = 20;
const DIRT: &str = "minecraft:dirt";

/// A flat, offline world of its own; closing its stdin or killing it stops it.
struct Server {
    _process: Process,
    port: u16,
    _data: tempfile::TempDir,
}

impl Server {
    fn start(binary: &Path, game_mode: &str) -> Self {
        let data = tempfile::tempdir().unwrap();
        let probe = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = probe.local_addr().unwrap().port();
        drop(probe);
        let mut process = Process(
            Launch::new(binary)
                .args(["-addr", &format!("127.0.0.1:{port}")])
                .args(["-game-mode", game_mode, "-difficulty", "peaceful"])
                .arg("-dir")
                .arg(data.path())
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .spawn()
                .unwrap(),
        );
        let mut line = String::new();
        BufReader::new(process.0.stdout.take().unwrap())
            .read_line(&mut line)
            .unwrap();
        assert_eq!(line.trim(), "ready", "the local server did not start");
        Self {
            _process: process,
            port,
            _data: data,
        }
    }
}

impl Client {
    fn state(&mut self) -> Value {
        self.call(Command::State)
    }

    #[track_caller]
    fn wait(&mut self, condition: Condition) -> Value {
        self.call(Command::WaitFor {
            condition,
            timeout_ms: None,
            max_ticks: Some(STEP_TICKS),
        })
    }

    fn ticks(&mut self, count: u32) {
        self.wait(Condition::Ticks { count });
    }

    fn chat(&mut self, text: &str) {
        self.call(Command::Chat { text: text.into() });
    }

    fn input(&mut self, input: InputCommand) {
        self.call(Command::Input(input));
    }

    fn release_all(&mut self) {
        self.input(InputCommand {
            release_all: true,
            ..Default::default()
        });
    }

    /// Waits until the player stands in a loaded `dimension`.
    fn stand_in(&mut self, dimension: i32) {
        self.wait(Condition::Dimension { id: dimension });
        self.wait(Condition::ChunksLoaded { radius: 1 });
        self.wait(Condition::Grounded { value: true });
    }

    /// Whether the crosshair is on dirt, which the flat worlds have only underground.
    fn aims_at_dirt(&mut self) -> bool {
        self.state()["target"]["identifier"] == DIRT
    }

    /// Opens the server's `kind` form, answers it and waits for the server to say `result`.
    fn answer(&mut self, kind: &str, title: &str, answer: FormAnswer, result: &str) {
        self.chat(&format!("/formfixture {kind}"));
        let opened = self.wait(Condition::Form {
            matches: title.into(),
        });
        let form_id = u32::try_from(opened["detail"]["id"].as_u64().unwrap()).unwrap();
        let after = self.state()["chat_received"].as_u64().unwrap();
        let respond = Command::FormRespond { form_id, answer };
        self.call(respond.clone());
        assert_eq!(self.state()["form"], Value::Null);
        self.wait(Condition::Chat {
            matches: result.into(),
            after,
        });
        assert!(self.try_call(&respond).is_err(), "form {form_id} is gone");
    }
}

fn move_and_build(client: &mut Client) {
    client.input(InputCommand {
        hold: vec!["key.forward".into()],
        ..Default::default()
    });
    client.wait(Condition::Moved { distance: 3. });
    client.release_all();
    client.ticks(SETTLE_TICKS);
    client.wait(Condition::Grounded { value: true });

    client.chat("/give dirt 8");
    client.wait(Condition::Item {
        matches: DIRT.into(),
        count: 8,
    });
    client.input(InputCommand {
        look: Some(Look {
            yaw: 0.,
            pitch: 45.,
            relative: false,
            frames: 0,
        }),
        ..Default::default()
    });
    client.ticks(2);
    assert!(!client.aims_at_dirt());
    client.input(InputCommand {
        press: vec!["key.use".into()],
        ..Default::default()
    });
    client.ticks(SETTLE_TICKS);
    assert!(client.aims_at_dirt(), "the server kept the placed block");
    assert_eq!(client.state()["held_item"]["count"], 7);

    client.input(InputCommand {
        hold: vec!["key.attack".into()],
        ..Default::default()
    });
    test_time::eventually("the block to break", || !client.aims_at_dirt());
    client.release_all();
    client.ticks(SETTLE_TICKS);
    assert!(!client.aims_at_dirt(), "the server kept the break");
}

fn quick_move(client: &mut Client) {
    client.call(Command::InventoryOpen);
    client.call(Command::InventoryClick(InventoryClick {
        container: InventoryContainer::Inventory,
        slot: 0,
        button: ClickButton::Left,
        shift: true,
    }));
    client.wait(Condition::InventorySettled);
    let inventory = client.call(Command::Inventory);
    let slots = inventory["inventory"].as_array().unwrap();
    assert_eq!(slots[0], Value::Null, "{inventory}");
    assert!(
        slots[9..].iter().any(|slot| slot["identifier"] == DIRT),
        "{inventory}"
    );
    client.call(Command::InventoryClose);
    client.wait(Condition::Screen {
        name: "Gameplay".into(),
    });
}

fn answer_forms(client: &mut Client) {
    let menu = FormAnswer::Button { index: 1 };
    client.answer("simple", "Menu fixture", menu, "FORM BUTTON 1");
    let decline = FormAnswer::Confirm { accept: false };
    client.answer("modal", "Modal fixture", decline, "FORM BUTTON 1");
    let submit = FormAnswer::Submit {
        values: vec![
            Value::Null,
            json!(true),
            json!("typed"),
            json!(6),
            json!(2),
            json!(1),
        ],
    };
    let result = r#"FORM RESULT enabled=true name="typed" amount=6 choice=2 step=1"#;
    client.answer("custom", "Form fixture", submit, result);
    client.answer(
        "custom",
        "Form fixture",
        FormAnswer::Close,
        "FORM CANCELLED",
    );
}

#[test]
fn a_script_plays_through_one_session() {
    if sibling("bedrock-core").is_none() {
        return;
    }
    let Some(server) = sibling("bedrock-local-server") else {
        return;
    };
    let first = Server::start(&server, "survival");
    let second = Server::start(&server, "creative");
    let mut client = Client::launch();
    client.connect(&format!("127.0.0.1:{}", first.port));
    client.wait(Condition::InWorld);
    client.stand_in(0);

    move_and_build(&mut client);
    quick_move(&mut client);
    answer_forms(&mut client);

    client.chat("/fixture_nether");
    client.stand_in(1);
    // The player respawns in the overworld, so leaving the Nether proves the respawn.
    client.chat("/fixture_kill");
    client.stand_in(0);
    client.wait(Condition::Health {
        min: Some(20.),
        max: None,
    });
    assert_eq!(client.state()["player_motion"]["respawn_input_held"], false);

    // Only the second server is in Creative.
    client.chat(&format!("/localtransfer {}", second.port));
    test_time::eventually_within(REPLY_TIMEOUT, "the second server", || {
        client.state()["game_mode"] == "Creative"
    });
    client.stand_in(0);
    let state = client.state();
    assert_eq!(state["held_item"], Value::Null);
    assert_eq!(state["protocol"]["ticks_dropped"], 0);
    client.disconnect();
    client.quit();
}

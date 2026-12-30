//! Tool names, descriptions and input schemas.

use developer_control::protocol::{MAX_FPS, MAX_SIZE};
use serde_json::{Value, json};

pub fn definitions() -> Value {
    let text = json!({ "type": "string" });
    let strings = json!({ "type": "array", "items": { "type": "string" } });
    let controls = json!({
        "type": "array", "items": { "type": "string" },
        "description": "Vanilla binding names (key.jump, key.attack, key.hotbar.1, key.togglePerspective), Bevy key names as local mods bind them (Digit1..Digit9, KeyF, F1, F5, Escape, Enter), or MouseLeft/MouseRight/MouseMiddle."
    });
    let keyframe = json!({
        "type": "object",
        "properties": {
            "t": { "type": "number", "description": "Seconds of game time after the path starts" },
            "position": { "type": "array", "items": { "type": "number" }, "minItems": 3, "maxItems": 3 },
            "yaw": { "type": "number", "description": "Bedrock yaw in degrees (0 faces +Z/south, 90 faces -X/west)" },
            "pitch": { "type": "number", "description": "Bedrock pitch in degrees; positive looks down, negative up. Used as given: unlike input.look, it is not clamped. This is the camera aim, not the additive picture tilt in state.view_tilt.pitch_degrees." },
            "fov": { "type": "number", "description": "Field of view in degrees; omitted keeps the player's" },
            "easing": { "enum": ["linear", "ease_in", "ease_out", "ease_in_out", "step"] }
        },
        "required": ["t", "position", "yaw", "pitch"]
    });
    let condition = json!({
        "type": "object",
        "description": "Exactly one of: {\"in_world\": null}, {\"chunks_loaded\": {\"radius\": 4}}, {\"screen\": {\"name\": \"Gameplay\"}}, {\"entity\": {\"matches\": \"cinnabar:hollow_warden\", \"radius\": 32}}, {\"camera_finished\": null}, {\"inventory_ready\": null} (an inventory screen is open and accepts clicks), {\"inventory_settled\": null} (no inventory request awaits the server). Unit conditions may also be given as the bare strings \"in_world\" / \"camera_finished\" / \"inventory_ready\" / \"inventory_settled\"."
    });
    // Built separately: one `json!` holding every tool exceeds the macro recursion limit.
    let local_worlds = local_worlds_schema();
    let log_filter_set = json!({
        "name": "log_filter_set",
        "description": "Replace the client's runtime log filter and return the resulting {spec, effective}. spec is comma-separated directives: category=level for the categories net, world, render, ui, packs, audio, input, core and session (levels error, warn, info, debug, trace), and raw tracing EnvFilter directives such as wgpu=warn. Each call replaces the previous runtime spec; the defaults and RUST_LOG stay underneath. An unparsable spec returns its parse error.",
        "inputSchema": { "type": "object", "properties": { "spec": { "type": "string" } }, "required": ["spec"], "additionalProperties": false }
    });
    let log_filter_get = json!({
        "name": "log_filter_get",
        "description": "Report the client's log filter as {spec, effective}: spec is the runtime spec last set by log_filter_set (empty when none) and effective is the whole active filter, including the defaults and RUST_LOG.",
        "inputSchema": { "type": "object", "properties": {} }
    });
    let benchmark_state = json!({
        "name": "benchmark_state",
        "description": "Read the effective window, camera, video settings, frame pacing, GPU, build and startup milestones.",
        "inputSchema": { "type": "object", "properties": {}, "additionalProperties": false }
    });
    let crash = json!({
        "name": "crash",
        "description": "Crash the client on purpose to exercise crash capture: panic, access_violation, stack_overflow or abort. The crash monitor writes a crashes/ folder and shows the crash window unless CINNABAR_CRASH_UI=0; the client is gone afterwards.",
        "inputSchema": { "type": "object", "properties": {
            "kind": { "type": "string", "enum": ["panic", "access_violation", "stack_overflow", "abort"] }
        }, "required": ["kind"], "additionalProperties": false }
    });
    let look_at = json!({
        "name": "look_at",
        "description": "Aim the player's view at a target without choosing an angle sign. Give exactly one of unique_id (an actor from state.actors) or position ([x, y, z] in world coordinates, e.g. a block); the client resolves the eye position and Bedrock yaw/pitch in degrees (pitch positive looks down, negative up, clamped as input.look is). Returns the resolved angles and target. Raw input.look stays available for testing the angle convention itself; see docs/reference/angle-conventions.md.",
        "inputSchema": { "type": "object", "properties": {
            "unique_id": { "type": "integer", "description": "Unique id of a tracked actor reported by state.actors" },
            "position": { "type": "array", "items": { "type": "number" }, "minItems": 3, "maxItems": 3, "description": "Absolute world [x, y, z] target" },
            "frames": { "type": "integer", "description": "Turn over this many frames (0 snaps)" }
        }, "oneOf": [{ "required": ["unique_id"] }, { "required": ["position"] }], "additionalProperties": false }
    });
    json!([
        {
            "name": "launch_client",
            "description": "Start a client built with `cargo build -p cinnabar --features developer-control` and attach to its control endpoint. headless hides the window; size is physical pixels at scale 1.",
            "inputSchema": { "type": "object", "properties": {
                "binary": { "type": "string", "description": "Client binary (default target/debug/cinnabar under the checkout)" },
                "size": { "type": "array", "items": { "type": "integer" }, "description": "[width, height], default [1920, 1080]" },
                "headless": { "type": "boolean", "description": "Create the window hidden (default false)" },
                "args": strings,
                "env": { "type": "object", "additionalProperties": { "type": "string" }, "description": "Extra environment, e.g. CINNABAR_MOD_COMPONENT" },
                "timeout_ms": { "type": "integer" }
            } }
        },
        {
            "name": "connect",
            "description": "Join a server. local_server starts the checkout's bedrock-local-server (make local-server) on a free loopback port first; pass showcase flags in local_server.args. Non-loopback addresses are refused unless allow_remote is set, since remote joins use the configured account.",
            "inputSchema": { "type": "object", "properties": {
                "address": { "type": "string", "description": "host:port" },
                "local_server": { "type": "object", "properties": {
                    "binary": { "type": "string" },
                    "world_dir": { "type": "string" },
                    "args": strings
                } },
                "allow_remote": { "type": "boolean" },
                "auth_cache": { "type": "string", "description": "Authorized private OAuth cache for this test join; omitted uses the launcher account." }
            } }
        },
        {
            "name": "input",
            "description": "Synthetic input delivered as real key and mouse events, so bindings, UI, menus and local mods (including showcase ability keys like Digit1..Digit4) see them. Held controls stay down until released. While driven, the window counts as focused and captured without grabbing the OS cursor; release_control hands it back.",
            "inputSchema": { "type": "object", "properties": {
                "hold": controls, "release": controls, "press": controls,
                "press_frames": { "type": "integer", "description": "Frames a press stays down (default 1)" },
                "move": { "type": "object", "properties": { "forward": { "type": "number" }, "strafe": { "type": "number" } }, "description": "Sign of each axis holds key.forward/back and key.right/left; 0 releases" },
                "jump": { "type": "boolean" }, "sneak": { "type": "boolean" }, "sprint": { "type": "boolean" },
                "pointer": { "oneOf": [{ "type": "object", "properties": { "x": { "type": "number" }, "y": { "type": "number" } }, "required": ["x", "y"], "additionalProperties": false }, { "type": "array", "items": { "type": "number" }, "minItems": 2, "maxItems": 2 }], "description": "Absolute logical window pixels from top left, as {x,y} or [x,y], applied before button edges; combine with press:[MouseLeft] to click." },
                "wheel": { "type": "object", "properties": { "x": { "type": "number" }, "y": { "type": "number" }, "unit": { "enum": ["line", "pixel"] } }, "additionalProperties": false, "description": "One scroll event; axes default 0, unit defaults line, positive y scrolls up." },
                "hotbar": { "type": "integer", "minimum": 1, "maximum": 9 },
                "scroll": { "type": "object", "properties": { "x": { "type": "number" }, "y": { "type": "number" }, "pixels": { "type": "boolean" } }, "required": ["y"], "additionalProperties": false, "description": "One wheel delta in lines, or window-logical pixels when pixels is true. Positive y scrolls up." },
                "cursor": { "type": "array", "items": { "type": "number" }, "minItems": 2, "maxItems": 2, "description": "Logical window coordinates for menu clicks and dragging; does not move the OS pointer." },
                "text": { "type": "string", "description": "Insert text into the focused editor through keyboard messages." },
                "look": { "type": "object", "description": "Raw Bedrock view angles in degrees. Use look_at for aiming at a target without choosing a sign.", "properties": {
                    "yaw": { "type": "number", "description": "Bedrock yaw in degrees (0 faces +Z/south, 90 faces -X/west)" },
                    "pitch": { "type": "number", "description": "Bedrock pitch in degrees; positive looks down, negative up, clamped to ±89.9. This aims the view; it is not the additive picture tilt in state.view_tilt.pitch_degrees." },
                    "relative": { "type": "boolean" }, "frames": { "type": "integer", "description": "Turn over this many frames (0 snaps)" }
                }, "required": ["yaw", "pitch"] },
                "release_all": { "type": "boolean" },
                "release_control": { "type": "boolean" }
            } }
        },
        {
            "name": "import_skin",
            "description": "Import a PNG, paired geometry JSON, or skin pack through the Dressing Room worker. The path is resolved against the checkout; poll state for completion.",
            "inputSchema": { "type": "object", "properties": { "path": text }, "required": ["path"], "additionalProperties": false }
        },
        {
            "name": "import_cape",
            "description": "Import and equip a PNG cape through the Dressing Room worker; in a world it is sent to the server as a skin update. The path is resolved against the checkout.",
            "inputSchema": { "type": "object", "properties": { "path": text }, "required": ["path"], "additionalProperties": false }
        },
        {
            "name": "chat",
            "description": "Send a chat line as the player; a leading / sends a command (e.g. /showcase souls).",
            "inputSchema": { "type": "object", "properties": { "text": text }, "required": ["text"] }
        },
        {
            "name": "clear_messages",
            "description": "Take the chat lines and queued toasts off the screen, such as a server's welcome before a screenshot. Later ones show as usual.",
            "inputSchema": { "type": "object", "properties": {} }
        },
        {
            "name": "camera_path",
            "description": "Take over the rendered camera with eased keyframes on game time (a single keyframe is a fixed free camera); the player's own view, movement and server state are untouched. release: true returns the camera to the player. Press F1 to hide the HUD, F5 for third person.",
            "inputSchema": { "type": "object", "properties": {
                "keyframes": { "type": "array", "items": keyframe },
                "easing": { "enum": ["linear", "ease_in", "ease_out", "ease_in_out", "step"], "description": "Default ease_in_out" },
                "loop": { "type": "boolean" },
                "hide_hand": { "type": "boolean", "description": "Hide the first-person hand while scripted (default true; restored on release)" },
                "release": { "type": "boolean" }
            } }
        },
        {
            "name": "test_cape",
            "description": "Install or remove an original local cape for animation captures. Changes only the local player's presentation.",
            "inputSchema": { "type": "object", "properties": { "enabled": { "type": "boolean" } }, "required": ["enabled"], "additionalProperties": false }
        },
        {
            "name": "sign_in_fixture",
            "description": "Show a fixed placeholder sign-in state in a hidden client launched with CINNABAR_SIGN_IN_FIXTURE. Never starts authentication or opens a browser.",
            "inputSchema": { "type": "object", "properties": {
                "state": { "enum": ["waiting", "opened", "browser_failed", "success", "expired", "error"] }
            }, "required": ["state"], "additionalProperties": false }
        },
        {
            "name": "test_accounts",
            "description": "Present a signed-in launcher whose Accounts picker lists placeholder accounts, so recordings never show real gamertags. Sign-in, sign-out and saved accounts stay untouched; switching changes only the in-memory selection. Refused unless the install is signed out (use CINNABAR_USER_ROOT for an isolated one).",
            "inputSchema": { "type": "object", "properties": { "enabled": { "type": "boolean" } }, "required": ["enabled"], "additionalProperties": false }
        },
        {
            "name": "global_packs",
            "description": "Stage or apply global resource packs as the Global Resources screen does (import them with launch_client args [\"--import-pack\", path]), then report the available and active lists and worker status. Omit action to only report; poll until busy is false and pending is false.",
            "inputSchema": { "type": "object", "properties": {
                "action": { "oneOf": [
                    { "enum": ["apply"] },
                    { "type": "object", "properties": { "activate": { "type": "object", "properties": { "index": { "type": "integer", "minimum": 0 } }, "required": ["index"], "additionalProperties": false } }, "required": ["activate"], "additionalProperties": false },
                    { "type": "object", "properties": { "deactivate": { "type": "object", "properties": { "index": { "type": "integer", "minimum": 0 } }, "required": ["index"], "additionalProperties": false } }, "required": ["deactivate"], "additionalProperties": false }
                ], "description": "Indices follow the last reported available (activate) or active (deactivate) list." }
            }, "additionalProperties": false }
        },
        local_worlds,
        log_filter_set,
        log_filter_get,
        crash,
        {
            "name": "state",
            "description": "Position, rotation (Bedrock view angles in degrees: yaw 0 faces +Z/south, +90 faces -X/west; pitch positive looks down, negative up), health, dimension, loaded chunk columns, nearby actors (nearest first), screen stack, menu, sign-in status (signed_in, checking or signed_out), camera and recording status, game time and active server packs, custom content counts and experiments. aim_forward is the unit forward vector derived from rotation, not the quantized pick ray. view_tilt.pitch_degrees is an additive picture tilt in degrees with pitch positive up, not the camera aim; do not read it as a heading. See docs/reference/angle-conventions.md.",
            "inputSchema": { "type": "object", "properties": {} }
        },
        benchmark_state,
        {
            "name": "wait_for",
            "description": "Block until a condition holds or timeout_ms (default 60000) passes.",
            "inputSchema": { "type": "object", "properties": {
                "condition": condition,
                "timeout_ms": { "type": "integer" }
            }, "required": ["condition"] }
        },
        {
            "name": "screenshot",
            "description": "Save the next rendered frame as a PNG (default under .local/developer-control/screenshots) and return it inline, downscaled to max_width (default 1280).",
            "inputSchema": { "type": "object", "properties": {
                "path": { "type": "string" },
                "inline": { "type": "boolean" },
                "max_width": { "type": "integer" }
            } }
        },
        {
            "name": "record_start",
            "description": "Record the window to MP4 through ffmpeg on PATH. fixed_clock (default true) steps game time exactly 1/fps per rendered frame, so the video is smooth however slow rendering is; use it with the local showcase server, since a remote server keeps wall-clock time (set fixed_clock false there for real-time capture). Game audio is captured and muxed in unless audio is false. Video is BT.709 limited range. The reply comes once recording has begun and names the encoder in use. record_stop writes two JSON files beside the video: <stem>.capture.json (build, GPU, settings, dropped frames, verified_realtime) and <stem>.events.json (keyframes, pack and shader changes, hits, kills, chunk milestones, frame times).",
            "inputSchema": { "type": "object", "properties": {
                "path": { "type": "string", "description": "Output .mp4, without `..` (default under .local/developer-control/recordings). Replaces an earlier recording there" },
                "fps": { "type": "integer", "minimum": 1, "maximum": MAX_FPS, "description": "Default 60" },
                "size": { "type": "array", "items": { "type": "integer", "minimum": 16, "maximum": MAX_SIZE[0] }, "minItems": 2, "maxItems": 2, "description": "[width, height] in even physical pixels, e.g. [1080, 1920] for vertical video. The window renders at this size while recording and returns to its own afterwards. Default: the window's size" },
                "codec": { "enum": ["h264", "hevc"] },
                "encoder": { "enum": ["auto", "libx264", "videotoolbox", "amf", "nvenc"], "description": "Default libx264 (software; libx265 for hevc). auto picks this platform's hardware encoder. Hardware that is missing, fails a test encode or fails to start falls back to software; record_stop names the encoder that was used" },
                "fixed_clock": { "type": "boolean" },
                "audio": { "type": "boolean" }
            } }
        },
        {
            "name": "record_stop",
            "description": "Stop recording and wait for the encode (and audio mux) to finish; returns the path, frame count, encoder, the manifest and events paths, verified_realtime, and dropped_frames/filled_frames: real-time slots the lagging encoder had no room for, which repeat the previous frame.",
            "inputSchema": { "type": "object", "properties": {} }
        },
        {
            "name": "quit",
            "description": "Ask the client to exit and stop any local server this session started. The client is killed after a grace period, which is as long as record_stop's when it still has a recording to finish.",
            "inputSchema": { "type": "object", "properties": {} }
        },
        look_at
    ])
}

/// One externally tagged action, as on the developer-control wire.
fn local_worlds_schema() -> Value {
    let action = |name: &str, properties: Value, required: &[&str]| {
        json!({
            "type": "object", "properties": { (name): {
                "type": "object", "properties": properties,
                "required": required, "additionalProperties": false
            } }, "required": [name], "additionalProperties": false
        })
    };
    let id = json!({"type": "string", "description": "Saved world id from list or create"});
    let by_id = |name| action(name, json!({"id": id}), &["id"]);
    let create = action(
        "create",
        json!({
            "name": {"type": "string"},
            "gamemode": {"enum": ["survival", "creative", "adventure"], "default": "survival"},
            "seed": {"type": ["string", "integer"], "description": "Text or signed 64-bit seed. Omit for random."},
            "flat": {"type": "boolean", "default": false},
            "cheats": {"type": "boolean", "description": "Defaults on in creative, off otherwise."},
            "experiments": {"type": "array", "items": {"type": "string"}, "description": "Experiment keys from list.available_experiments, e.g. gametest for Beta APIs."}
        }),
        &["name"],
    );
    let import = action(
        "import",
        json!({
            "id": id, "kind": {"enum": ["behaviour", "behavior", "resource"]},
            "path": {"type": "string", "description": "Absolute or checkout-relative .mcpack, .mcaddon or .zip"}
        }),
        &["id", "kind", "path"],
    );
    json!({
        "name": "local_worlds",
        "description": "List local saves and server status (default), create a single-player BDS world, import or inspect packs while closed, open and join, close, or permanently delete by id. Open starts asynchronously. Check list for errors or Eula and wait_for in_world. Only use accept_eula with authorization at the Minecraft EULA prompt.",
        "inputSchema": {"type": "object", "properties": {
            "action": {"oneOf": [
                {"enum": ["list", "close", "accept_eula"]},
                create, import, by_id("inspect"), by_id("open"), by_id("delete")
            ]}
        }, "additionalProperties": false}
    })
}

# Angle conventions

The angles an agent sees through developer control and MCP. The Bedrock wire convention is
authoritative; never flip a sign on the wire or in the server.

## Bedrock view angles (aim)

Used by `input.look`, `camera_path` keyframes, `state.rotation`, `PlayerAuthInput` and the other
network rotation fields.

- Units: degrees. Yaw 0 faces +Z (south), +90 faces -X (west).
- Pitch: **positive looks down**, negative looks up.
- Forward unit vector: `[-sin(yaw)·cos(pitch), -sin(pitch), cos(yaw)·cos(pitch)]`, so a
  target below the eye has a positive pitch and a negative forward `y`.
- The engine camera is YXZ with pitch positive up; conversion is
  `Quat::from_euler(YXZ, 180° − yaw, −pitch, 0)` and the inverse restores Bedrock degrees.

Only some of these are clamped:

| Value | Pitch limit |
| --- | --- |
| `input.look`, `look_at` | ±89.9°, the mouse-look limit `client_presentation::camera::PITCH_LIMIT` |
| `input.look` in the [renderer-free client](../../crates/headless/README.md) | ±90° |
| `camera_path` keyframes | None; past ±90° the camera is upside down |
| `state.rotation` | None of its own; a server can set a pitch past the look limit |

`state.aim_forward` is the forward vector above for `state.rotation`, computed with ordinary
trigonometry. Picks follow the look vector quantized by the game's sine table, which can differ by
up to about 0.01°. Use `aim_forward` to check a direction, not to predict a pick at a block edge.

## View tilt (picture only)

`state.view_tilt.pitch_degrees` is an **additive picture tilt**: it rotates the rendered picture,
has pitch **positive up**, lives for a frame and never reaches physics or packets. A tilt of -30 is
not an aim 30 degrees down; read `state.rotation` for aim.

## Mod SDK

Modding actor and native-frame angles keep the internal YXZ convention (pitch positive up).
Use `mod_api::bedrock_view_angles(yaw, pitch)` to cross the boundary instead of teaching each
caller the sign. `actor.yaw/pitch` reported to mods use the internal convention; `state.rotation`
uses Bedrock degrees.

## Aiming without a sign

Call `look_at` with exactly one selector:

- `{"unique_id": 42}` — an actor id from `state.actors`; the client reads its current position.
- `{"position": [x, y, z]}` — an absolute world point, e.g. a bed or other block.

The client resolves the eye position, computes the clamped Bedrock angles and turns the
player through the same path as raw `look`. The reply includes `eye`, `target` and
`view_angles_bedrock_degrees`, in the convention of `state.rotation`. Raw `input.look` and
`camera_path` remain available for tests of the angle convention itself and for scripted cameras;
they require explicit signed values.

The renderer-free client does not implement `look_at` and rejects it as an unsupported command.
A hidden window (`launch_client` with `headless: true`) is the graphical client and supports it.

Before treating a view as correct, confirm it with `state.rotation` and a screenshot where
the target is under the crosshair. `driven: true` alone does not prove the aim.

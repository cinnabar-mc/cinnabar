# Angle conventions

One reference for every angle an agent sees through the developer-control client and MCP.
The wire convention is authoritative. Nothing here changes packets, saved settings, WIT or
MCP field names: the descriptions and aliases only make the existing values unambiguous.

## Bedrock view angles (aim)

Used by `input.look`, `camera_path` keyframes, `state.rotation`, `PlayerAuthInput` and all
network rotation fields.

- Units: degrees. Yaw 0 faces +Z (south), +90 faces -X (west).
- Pitch: **positive looks down**, negative looks up, clamped to **±89.9°**.
- Forward unit vector: `[-sin(yaw)·cos(pitch), -sin(pitch), cos(yaw)·cos(pitch)]`, so a
  target below the eye has a positive pitch and a negative forward `y`.
- The engine camera is YXZ with pitch positive up; conversion is
  `Quat::from_euler(YXZ, 180° − yaw, −pitch, 0)` and the inverse restores Bedrock degrees.
  Do not flip the sign on the wire or in the server.

`state.view_angles_bedrock_degrees` is an alias of `state.rotation`.
`state.aim_forward` is the forward vector derived from those same Bedrock degrees.

## View tilt (picture only)

`state.view_tilt.pitch_degrees`, aliased as `state.tilt_pitch_up_degrees`, is an **additive
picture tilt**: it rotates the rendered picture, has pitch **positive up**, lives for a
frame and never reaches physics or packets. It is not a camera heading. A tilt of -30 is not
an aim 30 degrees down; read `state.rotation` / `state.view_angles_bedrock_degrees` for aim.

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
`view_angles_bedrock_degrees`. Raw `input.look` and `camera_path` remain available for tests
of the angle convention itself and for scripted cameras; they require explicit signed values.

Before treating a view as correct, confirm it with `state.rotation` and a screenshot where
the target is under the crosshair. `driven: true` alone does not prove the aim.

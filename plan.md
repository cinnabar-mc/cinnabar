# Cinnabar roadmap

Implementation status and acceptance requirements live here. Change history is
in [generated release notes and merged PRs](CHANGELOG.md). The
[completion ledger](docs/evidence/phases-2-5-completion-ledger.md) records acceptance
evidence; the [workspace map](docs/architecture/workspace.md) explains code ownership.

## Maintaining this plan

- Update the existing section when scope, remaining work or acceptance changes.
  Say what exists before describing a confirmed behavior gap or missing verification.
  Keep entries short; detailed behavior belongs with its code or existing reference docs.
- Keep provisional behavior and missing evidence explicitly incomplete. A merged PR,
  passing unit test or refactor does not by itself close a parity or performance gate.
- Keep each phase requirement ID consistent with the completion ledger. The architecture
  check requires each ID exactly once in its owning phase below.
- Write a brief imperative PR title and apply one category label for release history.
  Do not append a PR diary here or maintain a second handwritten changelog.
- Keep internal research and agent reports in the private maintainer checkout described
  in [AGENTS.md](AGENTS.md). Earlier plan revisions remain in Git history.

## Current priorities

1. Identify and resolve confirmed terrain, actor, movement and UI behavior gaps with version-matched evidence.
   Bedrock 26.70 terrain parity is incomplete for disc presses and icicles.
   Ice crystals project through the amethyst-cluster twin with exact catalog
   collision and light; their retail rendering and interaction acceptance
   remains incomplete.
   Brittle ice uses the pinned collision and friction data and still needs a movement parity check.
2. Qualify frame pacing, streaming, joining and retained memory on the reference hardware.
   Windows VSync queue depth uses coarse work estimates to try one queued frame and
   observed acquisition cadence to restore two. Failed probes back off exponentially;
   missing GPU samples leave the cadence policy running.
   Desktop VSync defaults to Off, preferring Immediate, then Mailbox, then FIFO, the same
   order as the `--no-vsync` session lock; Off (no tearing) prefers Mailbox, then Immediate,
   then FIFO. Mailbox can be bounded at refresh × frame latency on some Windows setups.
   Android defaults to On and queues two frames, so a frame slightly over one refresh period
   does not halve the rate.
   Menus use a display-refresh ceiling. In-game frame-rate limits default to Unlimited; fixed player caps remain authoritative, and VSync or Variable Refresh Rate may lower the rate.
   Capped input admission wakes at its own deadline before considering a later render
   prediction, so completed rendering cannot hide the requested cadence.
   Metal GPU admission uses a frame's recorded submission time once available, while
   retaining predictions for earlier queued work and frames not yet submitted.
   macOS adaptive refresh capabilities leave automatic VRR unconfirmed, and native
   Metal presentation logs expose the layer state and software cap. Fullscreen
   VSync-off cadence still needs hardware qualification.
   Displayed cadence, input latency and surface-reconfiguration
   stalls still need hardware qualification; this closes no acceptance gate.
   Startup reports the first presented menu frame, its CPU stages, critical-path milestones
   that partition the launch, per-pipeline readiness and texture uploads by call site;
   `devtool startup` covers warm and cold driver caches and carriers. Menu launches
   defer world carriers, collision binding and static GUI item geometry until the
   first completed menu frame; joins wait for the prepared bundle. World pipeline
   warmup also waits for that boundary, and terrain compute owners prepare on workers.
   DX12 keeps compiled shader bytecode across launches; its effect on Windows hardware is
   unmeasured. Other persistent built-in shader caches, background compilation of remaining
   world pipelines and release hardware qualification remain incomplete.
3. Verify complete session and input paths across supported platforms.
4. Simplify existing subsystem ownership without adding unnecessary crates or adapter layers.

**The unchecked boxes below describe full acceptance requirements, not absent features.**
Terrain rendering, movement, actors, chat, HUD, inventories and forms already have
implementations. These criteria come from the earlier plan and have not had a complete
status audit against current code. Check the implementation and later evidence before
treating an inherited entry as new work. Missing acceptance evidence means a feature
is not fully qualified; it does not mean the feature is unimplemented. This cleanup
closes no gate and provides no new runtime or performance evidence.

## Offline gameplay replay

A setting keeps a rolling camera timeline on desktop, and F10 or the game menu
saves it with nearby terrain. The Replays menu lists, opens and deletes clips.
The separate offline editor has an on-screen timeline, free flight, playback
speed, temporary camera keyframes, sky adjustments and an optional shader pack,
with mouse, touch and keyboard input. Desktop export supports silent landscape
and vertical MP4 at a fixed frame rate with FFmpeg. World changes over time,
actors, chat and coordinates with their visibility options, audio, custom-pack
fidelity, terrain beyond the saved area, saved edits, moving the free camera by
touch, opening and exporting on mobile, and device qualification remain
incomplete.

## Phase 0 — End-to-end acceptance

- [ ] Complete a sustained streamed-world acceptance run: join, move at speed, and
  break/place blocks to exercise live remeshing. Resolve outstanding command/protocol
  conformance findings, classify every decode error, and qualify frame and mutation
  latency against the current [live-testing requirements](docs/agents/live-testing.md).
  Use the current headless client workflow for scripted tests; keep captures local.
  The renderer-free client's attack, mining, use, container and form handling is unverified
  against BDS, Geyser and Lunar servers and has not been compared with retail Bedrock.
  Opt-in packet captures retain attack and mouseover pick geometry, input-frame identities,
  applied packet correspondence and remote actor time. Live comparison evidence remains open.
  Dimension definitions use an exclusive maximum Y and retain complete sub-chunks;
  live custom-dimension transfer acceptance remains open. Without an overworld
  definition, StartGame's Legacy generator selects Y 0..128 and unrecognised generators
  0..256. Overworld, Flat and Void keep -64..320, so vanilla's 0..256 choices for them
  (a level flag and a base-game-version gate) are incomplete.

## Phase 1 — Core service

The Go core and local stream boundary are implemented. Keep authentication,
encryption and upstream transports with the core, and client behavior with Rust.
Changes still need current protocol conformance, bounded framing and lifecycle coverage.
Server batch intake validates full replay movement bursts without a packet-count cap and
expands packet metadata in bounded windows, retaining byte and framing checks.
Live replay seek/teleport qualification and version-matched native batch-size
acceptance remain incomplete.
The pinned target comes from [the target manifest](assets/bedrock-target.json).
The generated codec and Go integrations target protocol 2225. New matchmaking,
stonecutter selection, cursor dragging, block passengers and registered audio packets
are decoded, counted and skipped until their client features are implemented.
The target catalog includes fire and wire connection states with empty collision;
collision, selection and connection-rendering acceptance for those states remains incomplete.
Disc presses and icicles remain reserved because their
new state geometry is unverified. Their collision, selection and rendering acceptance
remains incomplete. Reserved states, including education blocks such as underwater TNT,
draw full cubes of the pack's `missing_tile`, which is what the game draws for blocks its
packs don't describe. Their real art for packs that do describe them is not mapped. The official matching-protocol preview resource pack supplies
property domains and HUD inputs, including the combined hotbar-slot renderer.
Native acceptance of that renderer, retail resource-pack and full-client acceptance
remain incomplete. Frostbite presentation, freezing potion facts and ice-ball targeting and use
behavior remain unresolved until their native dispositions are verified. Aux-state
item routing retains the legacy owner catalog and needs current-version acceptance.
Brittle ice, ice balls, ice crystals and icicles retain missing-item
presentation until their current pack routes are verified.
Invalid saved-token contents recover through device sign-in, preserving the cache
until authentication succeeds. Filesystem failures retain credential-free operation
and numeric OS diagnostics. Live Windows recovery acceptance remains open.
Login device claims report a compatible platform and detected hardware model, keeping a stable
install ID and migrating old profiles. Linux uses the Windows desktop login platform to avoid
Lifeboat rejecting its Linux device claim. Live Linux authentication through StartGame is verified;
full-client rendering and acceptance on other servers remain incomplete. Browser sessions use the browser-reported
OS through the framed control handshake, omit unavailable hardware models and keep their
device ID through account changes, including when HTTP transport headers are absent. Xbox sign-in still uses the Android OAuth
registration; native Windows device authentication and other platform registrations remain
incomplete. Live acceptance of native device claims across platforms remains open.
Offline logins derive a stable UUID from the saved install device and exact persona spelling,
preserving it across new core processes. Missing or unusable owned profiles remain ephemeral;
the mapping does not recover earlier random UUIDs. Encoded-login regressions cover fresh-process
profile reuse and separation; rendered pause-menu reconnect acceptance remains open.

## Phase 2 — World rendering

Implemented: [terrain meshing](crates/meshing/src/lib.rs),
[packed biome storage](crates/world/src/biome.rs),
[biome tint preparation](crates/meshing/src/biome.rs), and
[cloud](crates/render/src/cloud_render.rs) and [weather](crates/render/src/weather_render.rs)
rendering. The criteria below concern complete target coverage, native comparisons
and resource qualification; they do not imply these systems need to be written.

Render Resolution provides a 10-100% world-resolution slider with FSR1 EASU
upscaling and optional RCAS sharpening. Both passes are bypassed at 100%. Bilinear
filtering covers pending or failed FSR pipelines, which compile on first use.
Menus, HUD and inventory previews retain native output pixels; the hand, world-space
nametags, shader-pack targets and Enhanced world effects use the reduced world size. Screenshots retain native output dimensions.
If native UI composition is unavailable, screen UI draws into the reduced view.
Until the player chooses a value, the default follows the live window and `HardwareTier`: about 1080p
of world pixels on Low, 1440p on Mid and native on High, between 50% and 100% (75% on Android).
Existing installs keep their earlier 100% (75% on Android) until Render Resolution is changed or reset.
The tier budgets, the 50% floor and upscaling cost still need frame-time and image checks on Low
and Mid hardware, including fullscreen transitions and moves between displays.
Dynamic Resolution is an opt-in toggle, off by default, that lowers the world resolution below Render
Resolution, to 50% at the lowest, while the GPU alone misses the frame rate, and restores it when
there is room. It never writes Render Resolution. It is a client-owned option with no Bedrock parity
claim, runs only in the native Vanilla renderer, and stays at the maximum without GPU timing. Hardware
captures are still missing: the hitch of each step, HUD sharpness on the first step from 100%, and
5-minute GPU-bound and CPU-bound stability on DX12, Vulkan, Metal and one Android device at 1x and 2x
MSAA. iOS GPU timing is unverified. Shader packs and Enhanced keep Render Resolution because a size change
rebuilds their view resources.
Launcher, partial and shared-output views stay native.
Lost surfaces are recreated on the existing device after retained outputs are released.
Repeated acquisition validation failures escalate from configuration to recreation.
Zero-size and oversized windows suspend window rendering and resume at a valid size.
Displayed recovery on Vulkan, DX12 and Wayland, oversized native-window resize,
displayed-frame pacing and complete resize/platform acceptance remain incomplete.

Video presets run from Minimum to Ultra. Balanced follows the device defaults, and
`HardwareTier` sizes render distance and MSAA for Quality and Ultra. Presets leave the
frame-rate cap, VSync, variable refresh rate, Render Resolution and Dynamic Resolution alone. Video > Overview
names the detected tier and adapter. The tier sizes still need frame-time and memory
captures on Low, Mid and High hardware.

Video > Performance has an Entity Distance slider from 50% to 100%, default 100%. Below 100% it
scales the 72-block draw limit for mobs and other non-player entities, stops their
animation past it, and applies the same limit to dropped items, which otherwise have none.
Players, picks, hitboxes and ticks never read it, and presets leave it alone. Block
entities, falling blocks, primed TNT, leads, fishing lines and nametags keep their own distances.
While a mod may outline actors, only dropped items follow the slider.
Frame-time captures in a mob farm remain outstanding.

An optional `render/frame-generation` build feature provides SDR world-image
optical flow, camera/depth interpolation and disocclusion filling. It has no
production caller or Video control and adds no generated presentations. Pipeline
and storage preparation runs before use; invalid inputs and explicit cuts reset
history. World depth and native colour may have different resolutions. Runtime
composition, scheduling/bypass policy, latency, hardware cost and platform visual
acceptance remain incomplete; see the [backend contract](crates/render/src/frame_generation/README.md).

### Terrain, materials and biome acceptance

- [ ] Close server-pack block and entity material parity. The behavior baseline, native
  evidence and confirmed gaps are tracked in the
  [material evidence matrix](docs/evidence/material-system.md); a row closes only when it
  is `implemented` with a named test. The entity material declaration, definition and name
  bounds are unverified implementation limits; past them a material draws without one. The
  Graphics Mode video option (Fancy by default) selects server packs' entity material list,
  `materials/fancy.json` or `materials/sad.json`; a change applies from the next pack application,
  not to the packs already loaded.
- [ ] Server block texture-set surface layers that do not fit the overlay's remaining terrain byte
  budget or page capacity are dropped, and their set draws colour only. That budget is an
  implementation limit, not a verified native one; deferred or streamed admission of the
  remaining layers is incomplete. Only the disabled Enhanced renderer reads these layers.
- [x] Cinnabar material binding conditions: block bindings take a `condition` evaluated once per
  block state by the existing block-state Molang evaluator, as permutation conditions are. Entity
  bindings take none: the schema rejects one, and the client binds unconditionally and counts the
  ignored condition in its aggregate entity material diagnostics.
- [ ] Stencil state stays partial: entity materials carry the complete stencil fields, but scene
  depth (Bevy's `CORE_3D_DEPTH_FORMAT`) has no stencil aspect, so stencil tests and writes are not
  rendered. The stencil rows close only with a stencil-capable scene depth target.
- [x] Material robustness covers malformed or removed packs, back-to-back generations and
  adapters that cannot represent a material. Device loss is an app-wide gap tracked under
  acceptance and release qualification, not a material one.
- [x] Offline material previews are not planned. `ui-snapshot` rasterizes UI meshes on the CPU and
  owns no actor or terrain pipeline; the developer-control snapshot's `materials` section explains
  a live session's choices, and the actor fragment's readback tests in
  `crates/render/tests/it/actor_colour.rs` pin define-driven draws.
- [ ] Material performance acceptance is missing. The join, streaming and frame-budget gates in
  `docs/agents/live-testing.md` need release captures on the reference M3 Pro and low-end laptop
  (pinned 30-player replay, three 120 s runs, cold and warm caches, Tracy with GPU timestamps);
  none exists yet.
- [ ] Close the opaque texture slice with matched native views, full-view remesh
  qualification, and fresh combined memory and steady-CPU measurements.
  Furnace, blast furnace and smoker face slots follow cardinal direction and lit state;
  native visual comparison and runtime replacement-pack acceptance remain open.
- [ ] Close cutout-cube and leaf visual acceptance. Preserve independent geometry,
  occlusion and cave-connectivity semantics, packed quads and coverage-preserving mips.
  Inventory terrain previews weight face tint by source opacity while retaining partial
  coverage. Matched-background and complete replacement-pack acceptance remain open.
- [ ] `P2.5-NATIVE-BIOME` — Qualify existing biome palettes and grass/foliage/water tinting
  against native output while preserving packed storage and the shared quad contract.
  Cube tint lookups round the interpolated chunk origin to the nearest block. Matching
  colour at negative coordinates against a retail capture remains unverified.
  Terrain particles use the dimension biome fallback until their column is published;
  initial-join rendered colour acceptance remains incomplete.
- [ ] Confirm or replace provisional biome blending using version-matched radius and
  kernel evidence. Cover abrupt boundaries, special foliage, custom-biome fallback,
  missing neighbours, replacement, teleport/eviction, GPU output and performance.

### Block-family and gallery acceptance

- [ ] Qualify static/non-cube models, blend/water and flipbooks, including native
  presentation and animation. Identify unsupported states before adding implementation.
  Hopper states compile a textured hollow bowl and directional outlet as a provisional fallback;
  matched dimensions, lighting and replacement-pack acceptance remain incomplete.
  Held end-rod models and narrow rod selection bounds are implemented; matched final-frame
  outlines and third-person held-item qualification remain incomplete.
  Chests retain pack face materials for destruction and mining particles;
  matched chest-particle presentation and custom destruction overrides remain incomplete.
  Mining particles accept packed and face-specific block events, preserving full hashed
  identities and the event's block material; matched in-world capture acceptance remains open.
- [ ] Qualify legacy particle events (`LevelEvent` `0x4000 | type` and 2009), which use the
  native `ParticleType` enum. For types without a dedicated handler, native emits one particle
  manually; Cinnabar runs the pack emitter instead, so burst counts may differ, and dragon
  breath (49) stays unmapped because its lingering emitter needs cloud variables. Types 1, 25
  and 52 have no identified native handler; the 1.26.60 client handlers are not yet compared.
- [ ] Close straw-bed native-gallery and replacement-pack acceptance. Both halves
  use pack geometry and face corners in all four directions at full sheet resolution,
  with a quarter-block collision and selection box; sleeping and in-game breaking
  cracks remain unqualified.
  Beacon base/core/shell compilation remains provisional: the base's 0.1-pixel
  bottom offset rounds to the model grid; matched world and replacement-pack
  captures, carried-item presentation and finer coordinate precision remain open.
- [ ] Qualify compact templates for slabs/stairs, thin attached faces, paired doors,
  trapdoors, connected panes/fences/gates and static chest/sign models. Check existing
  coverage before implementing a missing case. Keep conservative culling and connectivity
  until exact face-coverage behavior is verified separately. Inventory fences draw the
  native two-post shape, with separately textured rear and front rail halves and ordered
  surface overlap in meshes and fallback thumbnails. Acacia texture-boundary sampling
  remains unqualified.
  Walls use the carried two-post shape, and vanilla
  gate item meshes turn into the custom carried axis. Native wall/gate inventory parity
  and fresh integrated-frame acceptance remain unverified. World bamboo fences and bamboo
  fence gates stretch their native texture regions over each piece face; the bamboo fence
  inventory preview uses separate posts and three-pixel slats with independent texture
  regions. Exact compositing bytes and replacement-pack acceptance remain open. The down/up
  quarter-turn direction of turned bamboo rail and slat tops remains unverified, and world
  fence rails omit the outer end faces.
  World walls preserve the central post outside postless straight pairs, merge those pairs
  to their lower connection height, and use outside-facing UVs. Complete wall material,
  lighting and gallery acceptance remain open.
- [ ] Qualify weeping and twisting vine placement prediction. The held state is placed
  locally under (weeping) or on (twisting) a full, non-leaf support or a vine of the same
  kind. Slabs and other partial supports wait for the server, and full blocks that vanilla
  rejects, such as invisible bedrock under twisting vines, are not yet excluded.
- [ ] Predict bed placement. Door and bed items now report a local placement and start the
  repeat delay as native `DoorItem::_useOn` and `BedItem::_tryUseOn` do, but beds are drawn
  only from the server's update: native places both halves and colors them locally, and a
  prediction needs the same block entity color. Their local room check accepts any non-empty
  support; stricter native support and liquid rules remain unverified.
  A bed head with no block entity, or one naming no known dye, draws red, or the foot half's dye
  when only that half has an entity; a bed's break crack covers the cell up to mattress height.
  The red default and the crack height are unverified against native, and a foot entity in the
  neighbouring chunk recolours the head only after the head's own chunk next changes.
- [ ] Close paired-door presentation and interaction acceptance. Side faces mirror by the
  native swung-direction, open and hinge rule, and caps stretch the outer art rows along the
  leaf. Remaining: lower/upper state resolution, cross-subchunk neighbours, missing pairs, highlights, cracks,
  directional replacement-pack artwork and native-server toggle/picking input.
  Hand-use prediction resolves either clicked half against its matching partner
  and changes the lower half's open state; matched server and artwork acceptance
  remains incomplete.
- [ ] Close redstone component visuals. Redstone torches, repeater delay and output torches and
  comparator rear and front torches draw at their native positions from each block state.
  Redstone wire draws its flat line or cross art, wall climbs and 16-level power tint from the
  block state. Remaining: the bar a locked repeater shows instead of its delay torch, which needs a
  neighbour check.
- [ ] Close barrel/trapdoor visual acceptance, including facing/open states, grain,
  carried items, edge UVs, replacement materials and different texture resolutions.
- [ ] Close chorus visuals. Plants grow arms toward chorus neighbours and end stone below, with
  position-selected stubs elsewhere, and flowers draw their three bars. Collision reaches the edges the
  state's connections name. Drawing selects from the neighbours, as the 26.30 reference does; a
  1.26.61 server keeps the connection states set the same way, and whether the 1.26.60 client reads
  them instead is unverified.
- [ ] Close sculk block visuals. Sensors draw their half-height body and phase-selected tendrils,
  and shriekers their walls, floor and rim. Tendrils still ignore the dimmer vertex colour of the
  inactive and cooldown phases, and calibrated sensors keep their provisional shape without
  tendrils, crystal or facing-mapped faces.
- [ ] Close directional cube face mapping. Furnace-family cubes and the loom select pack
  faces (and the loom's top/bottom flips) from their facing, and the stonecutter turns its saw
  plane and top art with its direction. Pumpkins pick their face slot and variant from their
  direction and class. Observers, crafters, dispensers, droppers, piston bodies, jigsaws and
  vaults select each face's slot, UV turn and texture variant from their state; vaults also
  draw their inward-facing cutout interior. Piston bodies draw their three-quarter body with
  native per-face UV turns, and their head plate, rod and sleeve follow `PistonArm` actor
  progress or rest retracted without actor data. Arm collision places the same three pieces
  at the arm's client progress and adds none without actor data. As the native client does,
  the simulation ignores the reported `Progress`: each arm actor starts retracted, moves half
  a block per simulated tick toward its reported `State`, and pushes the local player out of
  the arm's cube on every tick it moves; prediction replay keeps each tick's progress. Arm
  rendering still follows the reported progress and wall time. A local BDS 1.26.61.1 keeps a
  player standing on an extending upward arm inside its head and corrects the lifted client
  back down once; whether the vanilla client draws the same correction is unverified. The
  client tick order of arm
  updates against the player's move, pushes while immobile or riding, chunk-resend actor
  lifetime and camera collision against arms are unverified. Blocks a piston moves
  (`MovingBlock`) collide in the whole cells their last step crossed, carry a player standing
  on them sideways, push the ones they overlap, and slime reverses the player's fall; none of
  it is compared against a recording. A carried block collides as one box around its own
  shapes, which is provisional for blocks whose native box differs. Incomplete: a push of more
  than half a block plus half the player's height, which native starts with a teleport when the
  way is clear, camera collision against moved blocks, and `MovingBlock` rendering. The body's up and down faces keep their own UV table, not yet
  reconciled with the shared flips for cropped spans. Native-server captures remain.
- [ ] Close chiseled-bookshelf native-gallery acceptance with two consecutive exact
  GPU-completed model-stream witnesses.
- [ ] Close resin-clump native-gallery acceptance with two consecutive exact
  GPU-completed model-stream witnesses.
- [ ] Close selector-alias opaque-cube acceptance for axes, TNT and deprecated states,
  with matched views and two consecutive exact GPU-completed cube-stream witnesses.
- [ ] Close cactus overview, stacked, grazing and inset-top presentation acceptance,
  with stable exact model-stream witnesses and zero contamination counters.
- [ ] Close cake presentation at representative bite states, with stable exact
  model-stream witnesses and zero contamination counters.
- [ ] Close candle and candle-cake native-world presentation acceptance, including smoke and
  flame placement against a native view; the ambient sampler emits their particles, but
  isolated composite geometry and texture fixtures do not establish the full result.
- [ ] Voice the lit candle's ambient crackle. The callback consumes the shared roll, but no
  ambient block callback routes a sound to the audio engine yet.
- [ ] Close farmland presentation at representative moisture states, with matched
  native views, stable exact model-stream witnesses and zero contamination counters.
- [ ] Close crop comparison, sub-unit sprite geometry, atlas-edge UV calibration and
  torchflower positional variation. Earlier bounded artwork fixes do not close this scope.
- [ ] Verify nether-wart geometry and selector acceptance independently of other crops.
- [ ] Select terrain-array entries for the remaining block classes. Pumpkins, cave vines,
  pale hanging moss and mangrove propagules follow their native class; the families in the
  input crate's open-array check (copper bulbs, cocoa, eggs, nether wart and others)
  still draw entry zero until each class's variant source is verified.
- [ ] Close all fixed slab/stair gallery poses with exact GPU witnesses, matched native
  views and a clean mutation-to-visible/performance run. Isolate backend/presentation
  faults from geometry; do not mask them with speculative renderer changes.
  Slab templates reverse north/east U and underside V while preserving height crops
  and boundary culling. Their registry-wide geometry guard does not close visual acceptance.
- [ ] Close vine attachment-mask, neighbour, connectivity and texture/UV acceptance.
  Adjudicate glow lichen and sculk vein separately rather than assuming identical rules.
- [ ] Close the exhaustive residual-family inventory for the pinned target. Every
  non-air state needs an authoritative accepted visual; provisional fallback does not count.
  Require zero diagnostic/provisional-fallback counters and current resource-cost evidence.
  Leaf litter has state-driven ground patches and flat carried-item routing. Its focused
  regressions, registry regeneration and Linux rendered comparison pass; matched native
  visual and replacement-pack qualification remain incomplete.
- [ ] Close thin-fence native acceptance. Iron and copper bars draw one plane per arm with
  two-sided, never-culled rails; other panes draw two planes with end caps only at four arms.
  Glass-pane rails stay unculled and one-sided: native culls them only against neighbours that
  hide them anyway, and its blend-layer backface state is unread. No side-by-side native
  render has been compared yet.
- [ ] Close coral-fan native placement and rendered acceptance for floor/wall orientations
  and replacement-pack artwork.
- [ ] Close tripwire-hook native placement and rendered acceptance across facing,
  attachment and signal states.
- [ ] Close shelf native-gallery acceptance across poses and powered states, and read the
  1.26.60 client's shelf tables. Bounds, front selection and face regions match the 26.30
  native tables. Base art draws full 32-texel sheet regions from quadrant layers, and a global
  pack's replacement art at another resolution draws in game across the whole sheet.
- [ ] Close shelf native-gallery, pack-pixel fidelity and live replacement-pack acceptance.
- [ ] Close scaffolding foot-ring support: the world model selects its foot ring from
  the fire top-support fallback or scaffolding below, which approximates the native block
  property across non-cube blocks. Top and bottom culling against neighbouring scaffolding
  has no native comparison yet.
- [ ] Close the static-sign gallery and native visual acceptance.
- [ ] Establish exact standing/hanging sign board, post and support geometry, UVs and
  GPU/native evidence. Provisional dimensions are not final geometry parity.
- [ ] Complete every exact-state GPU gallery page for the pinned inventory, with exact
  palette readback, two consecutive completed frames and matched native views. Derive
  page/state totals from the current inventory; support fixtures do not count as targets.
  The local server's block-gallery fixture enumerates raw palette states with neighbour
  samples and camera views; strict GPU witnesses and complete visual acceptance remain open.
- [ ] Verify the separately versioned block-entity inventory and renderer manifest,
  including chunk NBT, live updates, required variants and explicit GPU/no-draw evidence.
- [ ] Close every registered block-entity renderer route, gallery builder, required
  NBT variant and strict-final witness without deferrals.
  Chalkboard models use supplied runtime-pack box-UV geometry and world textures,
  with base-owned size, rotation and ground supports. Per-face UV overrides,
  default-pack resource coverage, text rendering, editing, placement and interaction
  semantics, complete native galleries and Windows resource correspondence remain incomplete.
  Bell frames are terrain models for every mounting and direction; the block entity draws
  the body with the native pivot and swing. Native visual comparison, the frame's render
  layer and which server update starts a ring remain unverified.
- [ ] Qualify the provisional block-entity carrier/render pass across its supported
  families, updates, animation and item contents; implementation alone closes no gate.
  Banner patterns share immutable layer descriptions and retain texture-name scratch.
  Animated layer arrays are reused only after readers release them; geometry and retained
  frame regression checks do not replace native visual qualification.
  Spawner preparation retains candidate, position, player and display scratch storage while
  preserving scan order, visibility priority and tick advancement. World changes retain base
  catalog analysis while replacing display lifetimes and server-pack bindings. Native visual
  and hardware frame qualification remain open.
  Shulker boxes follow their lids and attached blocks each tick; standing on an opening lid
  still needs retail acceptance.
  Local actor displacement also needs matched interpolation-timing acceptance.
- [ ] Close protocol/content integration findings and required upstream fixes through
  the current PR, review and acceptance workflow. Follow the current branch policy.
- [ ] Verify invisible-block presentation. Barriers and light blocks draw camera-facing sprites
  and structure voids textured boxes, each in its own marker layer shown while a creative local
  player holds a block of that layer. Remaining gaps: the main-hand-only held check, the
  unidentified level-renderer options and services that also gate or force the layers, the
  near-chunk limit, sprite size and alpha cutoff are unverified against native code, and
  native frame comparison is missing.
- [ ] Detail quads that native tessellation draws after a cuboid without a new vertex colour
  or light keep the last drawn face's shade and final vertex light. Bamboo leaves, lantern
  handles, candle-cake wicks, sea pickle caps and tips, brewing-stand panels and the
  stonecutter saw and candle wicks do this. Inset cuboid faces, such as bamboo stems and candle sides, still pick the
  nearest AO corner instead of interpolating across the face with the stalk's random offset, so the
  inherited light can differ from native.

### Lighting, atmosphere and publication

- Ordinary cube terrain reads encoded fog prepared once per atmosphere upload,
  retaining the existing linear output and lighting order. Matched-output GPU
  timing and Metal acceptance remain incomplete; encoded attachment output and
  material specialization are still unqualified.

- Chunk occlusion culling remains enabled by default and can be disabled in Video
  settings for comparison. It hides only sections proved invisible. The indirect
  renderer samples rejection counts asynchronously and skips GPU
  occlusion when it rejects too little terrain. Periodic probes warm GPU visibility
  before sampling and retain the CPU command caches between paths. Compute kernels
  fit device limits; bounded, recoverable cull storage falls back to CPU drawing
  when a complete table cannot be prepared.
  CPU-planned commands carry their base vertex and first instance in vertex offsets, as
  GPU-culled ones do, so release DX12 builds skip wgpu's indirect validation pass. Shader-pack
  terrain programs that read index builtins draw directly there. DX12 hardware frame-time and
  visual acceptance remain open.
  An invalid cave proof is replaced by an inline full search in the same update. A due
  rebuild of a still-safe superset runs on an immutable connectivity snapshot off the frame
  thread while the superset stays drawn and openings apply inline, unless its retained
  reach costs less than the snapshot copy or no worker thread can start.
  A developer-supplied cost calibration can select Hi-Z indirect cull passes by
  captured submitted indices per stream, matched to adapter, backend, viewport and
  sample count; raster occlusion keeps the count policy. Samples without a matching measurement use the existing count policy,
  and configuration changes restart admission before selecting work.
  Matched-output frame-time and movement qualification remain incomplete; no
  hardware cost calibration or default change is qualified.
  `CINNABAR_TERRAIN_RASTER_OCCLUSION=1` opts compatible Vulkan devices into
  current-frame raster tests of projected section bounds instead of building Hi-Z. An early solid depth
  subset leaves colour writes off; the late pass retains each CPU stream's colour
  order. Other devices retain their existing paths. Near-plane crossings and large
  boxes remain visible, and unavailable tests draw the complete ordered terrain.
  Matched-output frame-time and movement qualification remain incomplete;
  raster occlusion stays off by default pending hardware acceptance.

- Terrain sections wholly past opaque fog are not drawn; loading, meshing and upload are
  unchanged. The nearest point of each section is measured as the fog shaders measure it, with a
  one-block margin. A section stays unless the backdrop behind it is flat fog colour: under water
  or lava, in the Nether, or below eye level by day. Pack skyboxes, the End sky, stars, a low sun
  and clouds behind the section keep it. The cull starts behind the farthest unfogged or additive
  draw, such as particles, beams and name tags, and is off while mods, lightning, media screens or
  server shapes draw in the world. Shader packs, Enhanced, SMAA and motion blur draw all terrain.
  Matched live captures and frame-time measurements are pending.

  Sorted water draws coalesce adjacent contiguous reference ranges after particle
  interleaving. Pipeline, view, reference gaps and other draw kinds end a batch;
  model and mixed water/model runs retain their existing draws. Matched-scene
  encoding-time and target-GPU qualification remain incomplete.

- [ ] `P2.7-ATMOSPHERE` — Complete lighting, day/night, sky, fog, weather and cloud
  acceptance, together with the remaining terrain publication and remesh qualification.
  Each server fog stack replaces the last and draws its defined fog layers above the biome
  fog in send order, skipping unknown identifiers. Whether the game also clears that stack
  on a dimension change or respawn is unverified; it lasts until the next stack or session.
  An experimental vanilla point light follows the local player body at one block above
  the feet, independent of camera perspective. Vanilla fragments convert source falloff
  into fractional block-light levels and sample the existing lightmap, preserving sky
  light and texture shading without chunk rebuilds. Video settings expose a default-off
  toggle; the Quality and Ultra presets enable it. Strength and range are not public settings. Each held
  or dropped item receives a profile derived from its resolved Bedrock block emission:
  normalized emission controls strength and maps to a provisional 2–8 block radius.
  Up to eight sources (the local player plus the nearest seven remote-player or dropped-item
  sources within the configured render distance) are uploaded and fade to zero at its edge.
  Third-person actor models and dropped item models receive the dynamic lightmap
  contribution at their world positions; the first-person hand keeps vanilla lighting.
  The lightmap-based shader path is a prototype; rendered
  texture contrast and source blending still need visual acceptance. The strength/radius
  curve is an incomplete approximation pending a version-matched behavior reference;
  source color is fixed, there is no occlusion or
  shadowing, shader-pack and Enhanced renderers are not integrated, and visual/performance
  acceptance remains incomplete.
- [ ] Classify and remove moving bands/static under camera motion using coherent
  resident, frustum, submitted and GPU-completed identities. Change culling only when
  evidence proves a missing draw.
- [ ] Run identical-scene release FIFO/Immediate presentation comparisons and fix the
  demonstrated source of the artifact.
- [ ] `P2-CHUNK-PUBLICATION` — Qualify initial publication, steady streaming and full-view
  remesh against current frame/join/streaming budgets. Attribute decode, light readiness,
  queue wait, worker time, upload, submission and present latency independently.
  World resets remove owned terrain entities in one batch, coalescing lifecycle cleanup
  before new-session publications while preserving unrelated entities.
  Ordinary meshing now rechecks higher-priority deferred revisions within a bounded
  poll budget, with backoff while neighbours or light remain unavailable. Completed light
  members coalesce dependency notifications alongside ready and deferred candidates without
  preparing geometry. All three queues share bounded camera refresh and retirement across
  queue generations. Before geometry dispatch, ranked notifications from either camera
  generation receive readiness checks within the existing work limit once worker capacity
  exists, without waiting for unrelated queue refresh. Checked promotions use the current
  dispatch view's rank. Their deferred owner
  returns to ready only when its known halo is current, owed neighbours have arrived and
  output credit is available, so blocked notifications leave ready geometry eligible.
  This includes distant geometry outside direct camera
  probes. Hardware dirty-to-visible latency
  qualification remains open. Empty-section evidence and
  withdrawals use their separate allowance without spending geometry credits;
  both still share the frame operation cap. Ready air and withdrawals bypass geometry
  scheduler ingress and receive bounded service before decode and lighting, using the
  same publication limits and poll deadline. Staged worker completions receive a bounded
  share first, so fresh removals cannot starve staged empty or geometry results. Geometry
  preparation waits for worker and result capacity while urgent reserves and independent
  removals retain service. GPU upload preparation also stops admitting after its elapsed
  allowance, allowing one eligible upload to progress and retaining deferred permits and
  priority order. The allowance is larger while a loading screen hides the world. Uploads
  order by distance weighted toward the view, and only updates that waited through the
  starvation bound pass better-ranked ones. A pack reload that holds geometry no longer
  counts as GPU pressure, and removal caps recover as fast as geometry caps. Matched
  burst-frame, streaming and join qualification remain open.
  Eviction skips a second removal for settled air with an
  acknowledged GPU publication; dirty or unfinished sections still publish removals.
  Biome-only heights without section or publication ownership skip withdrawals;
  surviving meshes still invalidate when their sampled biome data retires.
  Changed lighting also preserves settled air's empty publication; first empty
  receipts and unfinished removals still receive service.
  Model output reservations share meshing's template-selection policy: fixed models
  reserve their own compound chains and neighbour-selected models keep a conservative
  allowance. Resource reloads refresh these bounds while retaining existing output
  credits. The shared output-memory limit is unchanged.
  Late blob replies for retired transactions no longer discard valid, still-needed
  blobs in the same response. Verified requested bodies arriving after ordinary-lane
  retirement can warm the cache for recovery. Ordinary updates wait in their bounded lane
  while missing bodies arrive. When that decoded lane fills, raw read-ahead reaches cache
  bodies behind ordinary bursts within the existing byte budget, preserving their FIFO order.
  Recovery can retire blockers at the raw byte frontier or a session boundary.
  Retained updates also preserve ordering with later cached terrain on the same column.
  Terrain requests use a packet origin that fits their absolute positions and leave distant
  columns queued for later packets. A packet carries at most 1,024 positions, because common
  server software disconnects above that, and later columns wait for the next one. The
  graphical and headless clients share this packing rule in `client-world`. Refused or
  unanswered heights share one retry per column. No retail side-by-side run has covered request
  splitting or retry timing, so both remain unverified.
  Failed sends restore demand, and view retirement still cancels stale columns.
  Cached and inline SubChunk replies wait per column, so a missing body holds only its own
  column. Newer terrain for a height replaces an older reply still waiting there and publishes
  at once; the late body only warms the cache. Vanilla installs entries
  independently but discards a second reply while the first waits, so replacing is a deliberate
  choice for servers that answer misses with new replies. How it orders block updates and full
  columns behind missing bodies is unverified, and no retail side-by-side run has covered this.
  Every unresolved SubChunk reply has a recovery interval that starts on arrival, retries its
  exact missing heights and preserves valid late bodies.
  Full cached columns retain their original biome and inline data while waiting for bodies;
  SubChunk recovery cannot replace that complete payload. Fresh recovery replies can request
  expired shared misses again. This interval is an internal liveness policy. Recovery of a
  permanently missing full-column body and sustained high-speed hardware qualification
  remain open.
  On a cold first column, an unanswered cache miss can block initialization when
  the server defers bodies until the client initializes. After the cache recovery
  interval the writer can send the one-shot loading completion while presentation
  and movement still wait for terrain. A dimension change restarts that wait, an
  answer that completes a column while others remain pending restarts the interval,
  and only one that leaves no column pending ends it. The interval starts when the miss is
  selected rather than flushed, and a decode backlog delays the answer that ends it,
  so a stalled writer or reader can still initialize early. This timing is provisional
  and remains unverified for parity.
  Sparse startup can complete without a publisher update after terrain decodes, stream
  and render work drain, and a later GPU frame completes. Empty-world initialization is
  verified; complete server-form and gameplay acceptance remains open.
  Failed required terrain writes discard the complete GPU generation. Live generations
  rebuild retained CPU meshes after bounded backoff, including with a zero upload budget;
  failed background candidates leave the active arena intact. Rebuilds use minimal growth
  and withdraw incomplete draws and shader-pack expansion. Optional growth preserves valid
  publications. Native low-memory recovery acceptance remains open.
  Column light batches reuse one resident sky-ceiling scan for section snapshots and boundary
  waiters. Dispatched light members retire their queued candidates, so completed
  columns do not consume later dispatch scans. Changed light faces return pending
  neighbours to readiness without replacing their revision or queue age. Completing
  an adjacent solve also wakes excluded neighbours when their shared face is unchanged.
  Exact whole-output light and valid provenance equality skips repeated boundary scans
  while the captured snapshots still match; changed outputs retain their existing scans.
  Near publication receipts consume changed residency columns between full snapshots,
  preserving unchanged receipts.
  Meshing workers retain palette decode and opaque/two-sided cube working buffers between
  sections. Oversized temporary buffers are discarded after a job, and idle workers release
  mesh scratch after five seconds. Published streams keep independent ownership. Hardware
  allocation, idle-memory and return-to-flight measurements remain open.
  Foreground chunk-data offload requires a full allocation of service polling
  that advanced commits; idle waits and worker-only service do not count.
  Ordinary polls keep intake first. An interrupted worker pass resumes with bounded
  completion and refill work before intake, without renewing intake's allocation.
  Intake keeps bounded progress even after its allocation expires.
  Decode, light and mesh result reads defer when a producer holds their bounded
  mailbox, preserving FIFO acceptance and capacity without waiting for publication.
  Saturated-producer frame and service-reclaim hardware qualification remains open.
  Biome-only inline updates preserve current light while
  remeshing tint; block changes and new residency still invalidate light.
  Meshing workers finalize shared geometry streams; main-world publication and render
  extraction retain those allocations through upload and retirement.
  Matched-output hardware preparation and streaming qualification remain open.
  Far Terrain and Full-Detail Distance are selectable in Video settings, with far
  terrain Off by default and retired saved values ignored. Coarsening retains overlapping
  fallback tiles until their replacement covers every known column, and its near
  mask follows changes to the outer view distance. Tile-level and near/far handovers
  keep both drawers through a 300 ms ordered, depth-ranked fade; settled tiles stay on the
  early-depth pipeline and a selection change ends only the fades it overlaps. The horizon
  follows the loaded radius and device tier rather than the requested render distance. Each
  tier has a hard GPU storage ceiling; selections over it coarsen, starting with columns still
  handing over, then draw the horizon in.
  Cached columns hold up to eight solid, water or translucent spans per cell, each with a stable
  block identity, biome and light, so pack switches recolour them in place. Tiles draw every stored
  span with its top, underside and exposed sides under its stored sky and block light, so
  bridges, canopies and islands stay clear of the ground. Coarse cells keep two to four spans
  and close gaps lower than they are wide. Sides toward unexplored columns are left out, and
  edge faces cover whatever any level beside them may draw. Water, ice and stained glass are a
  second layer of each tile, blended over the finished solid terrain in its own pass, so beds
  show through; a view without them has no such pass, and their quads share the tile's budget.
  Water hides more of its bed with depth, unlike near water, whose opacity follows distance. A
  sample shows one tile's water during a fade, and far water waits for near water to leave.
  Columns cached before ice and glass had their own kind draw them solid until seen again.
  The Overworld and the End have far terrain, each cached under its own dimension; the Nether and
  custom dimensions never summarise, cache or draw any. End islands are followed to their true
  undersides, with nothing drawn below them, and take block light only. A Java shader pack gets
  far terrain only by [opting in](docs/reference/shader-pack-far-terrain.md), drawn natively after
  its final pass; `dh_*` programs are not run. This completes the planned far-terrain code.
  Cross-level seams, light, colour, layers, fades, islands and the opt-in have tests that need no
  renderer. Caves in the Overworld buried over 32 blocks under a column's lowest surface are
  not stored, snow building up on seasonal leaves in a storm does not reach far tiles until the
  next reload, and light is an estimate until a lit column is summarised again on leaving full detail or the loaded area.
  The tier comes from the GPU kind, its dedicated memory and installed RAM, never from the
  recommended render distance. Tier ceilings are chosen from tile counts, not hardware
  captures.
- [ ] Close far-terrain hardware and visual acceptance. No capture or profile exists yet.
  Required: owner-approved captures of transitions, both layers and End islands; on/off profiles
  at 32+ chunks with quad counts, frame cost and tier budgets on UHD 620 and Metal; a flight at
  128 blocks per second without a hitch; a comparison with the retail Bedrock client in the
  Overworld and the End; and a live capture under an opted-in shader pack, with one that has not
  opted in showing no change in frame cost.
- [ ] Close mesh-neighbour readiness acceptance with slow-delivery and seam coverage.
  Distinguish eligible horizontal columns from the provisional full-neighbour/quiet-time
  fallback; its timeout is not established native behavior. New columns within two chunks
  renew it, so slow delivery can still mesh a chunk before the next ring reaches it.
- [ ] Close publisher membership/retention acceptance using FIFO-committed announcements
  and epoch identity. Keep raw-radius classification and confirmed player interest
  separate; no single enumerable Euclidean disk defines all server cohorts.
- [ ] Recheck reported sun/moon background rectangles and filter-edge artifacts using
  decoded pinned pixels and mip-edge tests across bright/dark skies and every moon
  phase. Fix any reproduced defects before closing their acceptance record.
- [ ] Close fresh release/native sun and moon comparisons, including horizon and
  filter-edge cases, before completing the visible-defect gate.
- [ ] Close precipitation geometry, wrapping, UV, occlusion, density and smoothing
  acceptance. Native wind/permutation, turbulence, block-light tint and view flags
  remain unqualified where the current implementation is provisional.
- [ ] Close volumetric cloud/layer acceptance from above, below, within and at grazing
  angles, preserving world anchoring, weather/fog fades and bounded GPU work.
- [ ] Recheck cloud scale, thickness, silhouette, shading, motion and seam differences
  with a fresh accepted native comparison gallery; resolve reproduced discrepancies.
  Deterministic mesher tests do not establish the rendered comparison.
- [ ] Confirm cloud texture scale, height, face shading, drift, day/weather/sunrise colour
  and distance-fade behavior for the pinned target. Historical profile approximations
  remain incomplete until calibrated against that target.
- [ ] Independently review and live-verify the final finite-cloud result.

The [family inventory](docs/phase-2-family-inventory.md) is a historical baseline;
regenerate target inventories from the current manifest before qualifying them.
See the [rendering reference](docs/reference/rendering.md) and
[chunk-pipeline architecture](docs/architecture/chunk-pipeline.md) for detailed contracts.

## Phase 3 — Movement and the local player

Implemented: [movement, collision and prediction](crates/sim/src/lib.rs),
[semantic input](crates/input/src/lib.rs) and the
[client interaction adapters](crates/client-interaction/src/lib.rs). Open acceptance
is a broader claim than the presence of these features.

- [ ] `P3-MOVEMENT` — Close movement, collision, prediction/correction and live-server
  acceptance for the pinned target. A server-compatible run is not full native parity.
- [ ] `P3.4-INPUT-CAMERA` — Close semantic input, camera and device-specific behavior.
  Touch remains open even when an owner-deprioritized touch witness does not gate a
  narrower scenario verdict.

Auto-steps ignore ceilings above the starting head along the path and need room only at the
landing, so carpet and closed trapdoors are walkable under a two-block roof; a retail packet
comparison of that step is outstanding.
A move ejects the player from overlapped blocks on the shallowest axis for two ticks, then
ignores them, also right after a teleport or correction. Under the server's
push-towards-closest-space flag it ignores them at once and a 0.1 horizontal velocity push
follows the tick. Boats eject for the same two ticks. Solid actors within two blocks raise the
ejection limit, a happy ghast's the most. A shulker raises it along its lid
only. Boats collide with stackable actors, players with collidable ones. Incomplete: only a
teleport into one block has a retail packet comparison.

View Bobbing offers Off, Full and Minimal. Minimal retains first-person hand bobbing
with a steady movement camera in both animation modes; hurt and death effects remain
independent. Full also bobs the native third-person cameras, while hurt, death and
hand effects stay first-person; the vanilla `third_person` preset's `minecraft:camera_player_bob`
component, which would also carry hurt and death camera motion, is not yet confirmed (incomplete).
In-world rendered acceptance evidence for this client option remains outstanding.

The Cinnabar spectator camera follows a selected remote player's streamed position
and head rotation. Attack selects the player under the crosshair, and Sneak returns
to free flight. The local body stays where it was, so the view ends once the watched
player leaves the server's tracking range.
Real-GPU rendering, remote servers and sneaking, swimming or gliding targets remain
unverified.

Historical movement acceptance scope includes sprint/double-tap/toggle timing, forced
sneak/crawl, mode entry/exit, flight, swimming/gliding, liquid correction and scaffolding
descent. Reconcile each case with current code and evidence before calling it a missing
implementation.
Fixed-tick movement and correction replay apply liquid sprint stops and sprint
speed-modifier edges before travel; see [swimming triggers](docs/reference/swimming-trigger.md).
Speed authority follows actor lifetimes and survives prediction resets.
The held sneak control guards edges, sinks in water and slows the coming tick, while the
crouch pose follows the space around the player and ends in flight. A pose changes the
colliding body after the move of its tick, as in the recorded session. Incomplete: against BDS
retail enters a 1.5-block opening on the tick sneak is pressed, one tick before Cinnabar, and what
selects between the two orders is not identified. The riptide release tick, open flowing water and
the tick powder snow and soul speed change the speed attribute also still draw small corrections.
Local physics replays one recorded 1.26.70 session with identical positions, deltas and move
vectors: flat walking and sprinting, sneaking, low openings, ledges, still water, creative
flight, teleports, knockback, position corrections, and moving while attacking and mining. The
attack and mining packets themselves have no such comparison. Gliding, riptide,
climbing, scaffolding, flowing liquids, bouncing blocks, touch, gamepad, server friction, air
drag and bounciness attributes, a full session of matched input packets and the raw jump and
sneak flags under a server input lock have no such comparison and stay unverified. Incomplete:
the touch control that toggles flight height. Lava's pull on a submerged player whose gravity
the server cleared is unverified. Movement speed attributes above 32 are ignored to keep
collision queries bounded; vanilla's limit is not confirmed.
Water currents use each block's material and the faces its shape closes, including stairs and
shelves. Incomplete: a custom block's `minecraft:liquid_detection` component is not read, and
`red_shrub` is assumed to let water past like other plants. Also unverified: the tick a crawl
resizes the player, lifts by a piston whose arm block arrives a tick after it moves, and the
position change when farmland is trampled.
Incomplete: live strict-server acceptance of the surface-exit and wet-jump sprint stops.
Server sprint metadata preserves the local Toggle Sprint request. Held sprint
restarts after a server clear when admission conditions hold. Native rendered
acceptance of server resets and corrections remains outstanding.
Elytra gliding retains the sprint state and its movement-speed modifier through
completed ticks and correction replay. Rendered acceptance of sprinting and
Speed-boosted glide camera motion remains outstanding.
The HUD paper doll keeps the world's gliding tilt. It still draws an elytra as chest armor
boxes, not the attachable's wings; that remains a confirmed gap.
Rockets carrying an owner in actor data read as attached to an entity, so the rocket
controller hides them; the native query body was not readable, so that mapping is inferred
from its description and the rocket tick.
A fresh jump press ends a glide after its first ten ticks unless the player has
Instabuild; an Instabuild glider holding jump instead climbs by vanilla's glide
input push, on live ticks and correction replay. Whether that push reads the glide
flag before or after the same tick's stop check is unverified.
Initial session pitch and yaw reach the local view before its first movement input.
Interaction rotation retains picked aim independently of body, head and camera input.
Active assistance publishes its target direction, or body facing when no target is found,
to the matching unsent tick. Ordinary crosshair input uses the direction lookup table.
The touch and classic control modes aim interactions along the ray through the finger and report their interaction model; picking from the camera origin in third person, the idle selection between touches and camera-actor substitution remain incomplete.
Once a world hold starts mining, dragging turns the view from its first movement and aims through
the mining finger until release, including while passing over air. Incomplete: other world fingers
turn only past a travel threshold and a use hold ends there, while vanilla turns from the first
movement and keeps either hold pressed until the finger lifts.
Each finger landing on a touch control is its own press, including before a frame saw it
released. As vanilla's touch buttons follow one finger at a time, a finger landing on a control
that an earlier finger still holds does not press it. Incomplete: a control pressed twice within
one frame presses once, as touch has no ordered event stream like desktop, and a control handed
from one finger to another stays held instead of releasing as vanilla's does.
Keep raw, analogue and processed input semantics distinct. A boat steered from its
controlling seat is client-predicted with vanilla paddle, momentum, steering and buoyancy
constants; rendered BDS acceptance covers straight and turning rows. A seat that locks
rotation turns the rider's view with its vehicle and holds it within the seat's range.
A vehicle correction rewinds the boat to its tick and replays the recorded inputs. On water the
client and server draw their waves independently, so heights still differ there, as in vanilla.
Incomplete: whether vanilla sends the paddling input flags from the keyboard is unverified.
Server motion of a predicted boat replaces its predicted motion; vanilla's handling is
unverified. Horse prediction and boat-to-boat collision remain open.
Native boat hulls draw vanilla's depth-only box after all opaque geometry and before water, so
water stays out of the hull; rafts have none, as in vanilla. The blended layers of the boat and
its riders draw before the box, as vanilla draws every actor before it. Incomplete: vanilla drops the
box while the block above the boat is liquid, and Cinnabar does not yet. A shader pack that draws
water draws it before the box, so water still shows in the hull. Authored hulls get no box, which
is unverified against vanilla. Depth-tested mod highlights of a boat or its riders test against
the scene depth the box wrote, so they leave out the parts of the hull and riders under it.

The block climber rewrites its contact flags after each movement tick; the descent
action reads the retained contact before movement. Prediction sync reports those values
with newer accepted server flag edits, which retained corrections also apply before input
on replay. Each input frame retains the server edits it consumed and its original live
entry flags. Replay rebuilds contact without replacing that comparison capture. Per-bit
edits survive unrelated replays before and after consumption, including unstamped and
future-stamped edits. Powder snow uses the mover's contextual query,
including step and sneak-edge checks: snow-standing wearers get the full block, and falls
over 2.5 blocks get the 0.9 fall-into shape. Replay refreshes historical fall distance
while preserving the live value through spatial copy-back and snaps. The next input
retains any restored live value so later replays consume it at the same boundary.
No-move ticks preserve it unless an action or contact
clears it. Flight toggles, bubble columns, honey sliding and water entry clear it at their
movement phases; lava halves the retained distance before the current drop, and slow glide
uses its entry velocity. The missing touch descend control, first-tick terrain seeding,
coordinate/query recovery and broader custom geometry remain inherited incomplete work.
Correction sync retains individual accepted flag writes, cached passenger movement,
explicit dimensions and unscaled local pose sizes. It reports accepted movement speed
independently of simulation admission. Unsupported attribute models leave reporting
with the actor's current value. Retained corrections arm its idle countdown;
bare snaps do not. Pose triggers refresh their independent bits after each local tick.
Sparse dimension writes preserve the untouched accepted component, including local
pose sizes. Dimensions enter gameplay with ordered metadata controls, and correction
replay retains their order alongside flag writes. Accepted pose corrections resize
before replayed local rules can end the pose within the same tick.
Network and synthetic local actors
share arrival-ordered authority lifetimes. Rendering uses a separate nonzero lifetime,
including for the initial synthetic local body and first-person hand.
Received local spawns, removals and dimension resets publish complete replacement
authority through the same ordered controls. Synthetic creation keeps that lifetime
and its already accepted updates and effects. Replacement retires cached flags, pose
comparisons, dimensions, item use and movement attributes. Replay retains ordered
actor and controller writes independently of the replaced actor state.
The local player's direct passengers do not take its picks and aim assistance, as vanilla's
actor picking skips them; riders of those passengers stay pickable. They also do not block
its predicted movement, which is provisional because the native collision rule for a
player's own passengers is unverified (incomplete).
Passenger order follows vanilla's `Actor::addPassenger` and `ActorLinkSystem::_tick`: links
apply in arrival order, a player boarding behind a non-player takes the front seat, and a
rider whose actor is missing never holds back later riders. A rider spawning in its link's
tick keeps its place; one spawning later boards behind. The controller is the player in the
controlling seat of a boat or a saddled, tamed horse. Deviation: vanilla drops a link whose
actor is missing at its tick and relies on spawn-embedded links; Cinnabar keeps it until
either actor is removed, so a server that never re-links still seats the rider.
Getting off a mount places the player client-side, as vanilla's client does unless the mount
is flagged for server-only dismounts: the player tries the eight blocks around the vehicle
across its heading first, at its level, a block up, then a block down, stands on the first
with a floor and room, and reports that position in its stop-riding request. Without a free
block it stays at its seat. It gets off only in a tick where transport takes the request
once nothing from the seat is still outbound (movement queued or not yet written, a held
item release, attack, block-use or item-release work), the last tick completed and every
column around the mount has arrived. While seated movement already produced is still going
out the frame runs no ticks, so the backlog drains and input does not move the mount; a
release facing a tick still to come lets the ticks run. That hold is decided once per frame
as block use starts, before item use and movement read whether a tick runs, so a buffered
pick or a server item-use write waits for the tick that does run; a press first seen in a
frame holds from the next frame. Once off, the
client world's mount view rides the player on nothing until the server's links for it
change; movement, seat pose, view lock, animation, actor picking and collision read that
view, so a link the server sends again seats the player for all of them, while the
committed link waits for the server's unlink; another vehicle's unlink leaves it. A player
left inside the vehicle's box (no free exit, as in open water) passes through the vehicle
until it no longer overlaps it, rather than being lifted on top. Incomplete: that
pass-through is unverified, since vanilla's overlap handling in its swept collision could
not be read and only its push path is known to skip the vehicle just left; the still-vehicle motion
threshold is unverified; each block counts as one box around its collision shapes; blocks
vanilla exempts by flag or state other than scaffolding are not exempted; legacy worlds'
older exit patterns and activator-rail ejection are not implemented; until the server's
unlink arrives, the HUD, inventory, item use and mining speed still treat the player as
mounted.
Server-driven gameplay pose and item-use starts, Riptide flag lifetimes,
block-climber flags, custom collision definitions, transition-tick packet ordering
and broader live-server qualification remain incomplete.
actor and controller writes independently of the replaced actor state. Unknown passenger identities
defer controller selection until their arrival order can be resolved.
Block-climber flags, custom collision
definitions, transition-tick packet ordering and broader live-server qualification
remain incomplete.
Animation-only flags must remain separate from gameplay and correction authority.
Snapped corrections and teleports keep the local input tick when the server stamp is
unretained or ahead; acceptance on servers that stamp their own clock is outstanding.
Teleports land live without replaying. Within 16 blocks they keep retained history for later
rewinds; farther ones and Reset moves with a retained stamp clear it. A correction of the newest tick takes effect
one tick later, after that tick's input is sent as sampled. Normal and Rotation moves leave
their offset as velocity.
A Normal-mode local `MovePlayer` with resident target terrain eases position and rotation over three ticks,
including correction replay, preserving the packet's position precision. Vehicle IDs resolve at each
packet's ordered commit: unknown IDs take this path; resolved vehicles keep the correction path.
An unloaded target is placed directly without replacing an active ease.
Actor moves the server forces on the local player ease the same way, toward their aim as well, over
the packet's duration when it is longer; only unloaded targets and marked teleports of at least half
a block are placed. A move that must complete holds later ones until it lands.
Incomplete: travel ordering, using collision-origin availability as terrain residency, the grounded
interpolation adjustment, correction-path handling for mounted targets, broader exact-version
confirmation and live acceptance.
Server sneak updates preserve local hold/toggle intent, and the next completed input
corrects a conflicting stance through start/stop actions retained across tickless frames
and replay. An agreeing server stance adds no action and leaves earlier queued actions intact.
Server glide/swim/crawl and Riptide spin flags start or end the local state
without start/stop actions. Each retained frame captures the flag word it starts with; a
stamped write becomes a correction of the following frame where it differs from that
capture and requests replay when that following frame is retained. Current stamps
wait for the next frame; a future stamp joins the current frame without immediate replay.
Replay keeps the starting frame's capture, refreshes later ones and copies the replayed
word back to the live state, keeping the live spin and glide counters, swim blend and
camera eye blend. Item use reconciles with the word's item-use bit only on movement ticks:
a set bit starts the selected item's use and reports `StartUsingItem` (an item without a held
use completes on the next tick, and whether vanilla slows that tick is unverified; an empty
hand keeps the flag set), a clear bit stops the use without a release transaction, and a
spectator game-mode change stops it in packet order. Queued releases retain a pending server stop
until their actions resolve; expiring the edges applies the stop without a release transaction.
Queued local presses keep their normal transaction admission before a server start occupies the use. Each tick refreshes the in-use stack,
count included; release validation compares the whole stack. Two further stack properties,
including charged-item state, remain unmapped in the retained item data. Replayed ticks
keep the slowdown their live tick recorded. Glide, swim and crawl retain independent bits beside flight;
their own trigger transitions produce actions, and their combined state feeds
the compact body, swim blend and eye offset. Replay preserves the pending swim-blend
input across immobile pose transitions; only changed swim or crawl corrections replace it.
Before travel, each tick of a Riptide spin strikes the mobs within a block of the player's box,
scaling velocity by -0.2 for each and ending the spin; the previous move's side collision, its
ground contact after five ticks, and age end it too. Replay reuses the count struck live.
Still incomplete: block-climber flags, and live-server evidence for these adoptions and for
Riptide. The tick on which a mob strike lands is unverified: a local dedicated server
bounced the player about two ticks after the client did.
Live-server pickup and remote-player stance acceptance remains outstanding.
Sneaking box height, pose fit and crouch eye follow StartGame's base game version
(standing height before 1.20.10), including server resizes after prediction resets.
Near-contact collision fixes do not establish complete collision-engine parity.
Remote player presentation interpolates received positions along straight segments,
which can cross a block corner between clear endpoints. Teleports discard that
segment immediately. A remote player teleport also releases the old riding link before
the next seat update. Behavioral coverage of these cases does not establish
live-server movement acceptance.
Authored base seats resolve mount scale and player riding height, then share the
[native-origin conversion](docs/reference/rider-seat-origins.md) with streamed seat
metadata for local and remote passenger placement. A passenger whose mount type has no
seats and that streams no seat offset sits at the mount's origin, as vanilla's client places
every passenger from its synced seat offset, which defaults to zero; the local player's
inputs report that seat. Unlocked player riders retain
look-driven body turns while seated, and explicit seat-facing locks still override
the animation. Live bench camera/body alignment and special passenger families
remain unqualified.
Remote alive notices restore depleted health to the streamed maximum while keeping
movement interpolation intact. Repeated notices preserve a living actor's hurt timing.

Camera aim-policy reports are sent only for cameras configured by server presets,
distinguish both third-person views and retry changes that have not entered the outbound
queue. Camera and spline registries are scoped to the current session, including the first
frame after a reconnect, while dimension changes retain them. Which camera wins when an
inherited first-person preset competes with the base camera is unverified. Complete camera
activation acceptance remains open.

See [gameplay/session ownership](docs/architecture/gameplay-session.md),
[effective movement speed](docs/reference/effective-movement-speed.md) and
[camera behavior](docs/reference/camera.md).

## Phase 4 — Entities and equipment

Implemented: [actor rigs, Molang, controllers, attachables and pose evaluation](crates/actor-animation/src/lib.rs),
with [client presentation](crates/client-presentation/src/lib.rs) and
[rendering](crates/render/src/lib.rs). The open gates require complete behavioral
and rendered qualification, not initial implementation of those systems.
Frame sampling retains matching expression, layer and composition results and evaluates
remote body batches on the caller and available shared workers with ordered budget
reservations. Equipment placement reuses unchanged owner and attachment inputs. Rig plans
retain clip masks and name indices sized to each skeleton. Rig plans and prepared skins
share cape and cosmetic attachment bindings. Bodies are admitted nearest first: up to 256
distinct skin, cape and cosmetic textures within 128 MiB, with later bodies skipped before
sampling, and an instance overflow drops whole actors from the far end. Hardware crowd captures and full temporal/visual
qualification remain open.
Remote players remain eligible while their collision box contains the camera. Render and
animation bounds containing the eye survive frustum rejection after distance admission;
matched overlapping-player visual qualification remains open.
The exact pinned modern snow-golem sample restores the
[retail arm cube binds](docs/reference/snow-golem-rendering.md) while
preserving animated bone frames and authored replacements. Matched arm geometry,
turning, lighting and depth qualification remains open.
Ocelot controllers receive the native movement-state variable from synced flags before
authored pre-animation, including sitting and native flag precedence. Custom actors
inherit their advertised ocelot base. Contributor gameplay captures confirm the sitting
pose; moving-state visual qualification remains open.
Named villager eggs use the selected current actor's
[spawn egg icon](docs/reference/retail-villager-eggs.md), preserving authored
aliases and indices. Generic villager auxiliaries resolve their declared current
replacement when available, falling back to the original actor instead of indexing
the atlas. NPC eggs retain the actor's
icon for both a server-announced named item and the legacy generic selector,
even though the retained registry omits the named item. Generated protocol
selector facts cover all 91 generic egg variants. Gameplay comparisons confirm
the legacy trader artwork and visible server-announced NPC egg.

Pure numeric Molang expressions use bound f32 lane programs with load fusion;
mixed values and effects retain the generic evaluator, including exact budget tails.
Full rig history and rendered qualification remain part of the rig item below.
Body and custom-skin composition use shared parent-first programs and caller-owned
output, including attachable root modes and legacy attacks. Alternate render
geometries and skin layers retain recursive composition. Rendered and live
performance qualification remains open.

Body-slot equipment retains its replicated identity and selects authored attachable
geometry, artwork and owner-root placement. Startup harness definitions are completed
from tagged items and present pack resources. Resource-only session overrides reuse
those definitions while preserving authored item conditions. Expression roots retain
the worn slot through owner placement; worn equipment counts exclude hands.
Missing copper armour definitions reuse standard pack definitions when the matching
textures are present. Authored item bindings retain precedence.
Armor trim identifiers survive canonical stack and equipment admission. Inventory icons,
player previews and worn armor compose the active pack's trim masks and palettes over
their selected artwork, preserving dye and enchantment state. Authored pattern and palette
aliases override the native paths. Worn and preview compositions retain their admitted
owner definition; held session icons retain their selected sprite placement. Worn composition
preserves authored controller color and opacity. Dropped items and item frames draw a trimmed
armor stack's trimmed icon, as native icon lookup does for every item drawer. Server armor
tagged `minecraft:trimmable_armors` with an armor `minecraft:wearable` slot takes trims the
same way, without a same-material darker palette: worn armor reads its attachable's aliases,
and icons read the `minecraft:icon` `<material>_palette` textures. Two gaps remain: an icon's
own `icon_trim` mask (an item atlas key) is not resolved, so such icons stay plain, and icon
palettes outside `textures/trims/` are not retained by the pack catalog. Full native trim
visual qualification remains incomplete.
Multi-pass body equipment and matched native visual qualification remain incomplete.
Baby mobs that publish `variable.use_dedicated_baby_armor` draw the pack's dedicated baby armor
models and textures. The startup compiler fills the pinned attachables' missing branch with
owner-conditioned variants that use those assets; session collection completes the same
variants. A pack definition conditioned only on its owner replaces the installed variants of those
wearers; any other pack definition replaces them all. The exact native baby selection rule, and how
native pack layers order several definitions of one item, remain unverified.
A worn trim shows only where the render controller, reading `variable.has_trim`, selects
`variable.trim_path`, drawn as the trim over the definition's default texture. The dedicated baby
models accept no trim, as the sample's `armor.v2` controller prefers the baby texture to a trim.
Native visual qualification remains incomplete.
Inventory and HUD player models draw prepared block headgear on the captured head pose,
using the world renderer's shared placement. Headgear scale, vertical placement and held
pumpkin orientation still need native visual qualification; other player previews remain
incomplete. Inactive UI body controllers suppress block headgear with the body.

Villager and zombie-villager profession layers retain their authored second sampler
and colored transparent keep masks alongside biome clothing. Babies and unemployed
villagers retain their authored material choices. The pinned villager brim provisionally
uses the sibling zombie model's bind; its native villager default remains unverified.
Matched native captures, masked-material MSAA edge qualification, single-texture masked
material parity and independent server-pack sampler overrides remain incomplete.

Server-pack attachables can supply worn and held models, with an optional item-icon
fallback for held models. Packs that only re-texture the stock bow or crossbow keep the
attachable's poses in Bedrock animations, matching native first- and third-person draws, and
use native item sprites only under Java animations. Texture-only spears and tridents still
draw as native item sprites in both styles; that choice is unverified against native.
Script-based helmet inference is provisional and recognizes
specific head/hand branch names. General slot inference and rendered qualification remain
incomplete. An attachable whose item names no worn slot, such as a server cosmetic, draws in
whichever armor slot the server places it, as native does, with its own controllers, authored
pose and texture meshes. Armor that names another slot stays hidden there, which is unverified
against native. The UI player preview still paints worn attachables onto armor boxes
instead of drawing their own models; that remains a confirmed gap. A pack's attachables have no binding or texture count limit, and all their art
is decoded and placed at join. Native queues each texture when it is first requested, and
no native count limit has been found, so this is not yet matched: decoded art past
Cinnabar's 1 GiB per-pack ceiling is counted, logged and left out, and deferred loading
remains confirmed incomplete. The compile cache bounds its 1 GiB by compressed size on disk,
so a stack whose entity pack is larger uncompressed still reuses its compile after a restart.

Animation timeline keys follow native's schema: only plain decimal keys such as `0.5` are
times, other keys are ignored, and each channel's keyframes play in time order. A malformed
animation is skipped on its own while the rest of the stack applies. Native's schema skips
only an unmatched member; matching that for members other than timeline keys is incomplete.

Client-entity render controllers evaluate each layer's activation, geometry, texture and
pose in authored order. A completed all-false activation result suppresses the base body
and its skin/cape/cosmetic attachments; absent controllers and unresolved artwork retain
their distinct fallback behavior. The description's `hide_held_items` expression controls
held equipment independently of worn armor in the actor's world or UI render context.
Tick, frame-sampled and retained outputs carry these policies. Every passing controller draws
its chosen model in list order, posed by bone name from the rig. A player's own rig keeps its
default model, which the skin replaces, so a pack's cosmetic controllers listed ahead of the
body draw beside it with their catalog textures. When only such models pass, the player
still draws its skin body, whose slot capes, hats, flames and equipment read; native draws no
default body then, which remains incomplete. Attachable roots take the first passing
controller model that has the parent bone, then the body, as native
`attemptToSetParentBoneMapping` does. A player's body layer keeps
the body slot and draws before controller models listed ahead of it, which differs from native
list order only where a blended model overlaps the body. Other entities still choose their
primary rig controller at compilation, the UI paperdoll and first-person hand draw only the body, how native substitutes a
skin's model for controllers other than the body is unverified, and version-matched in-game
acceptance remains incomplete.

- [ ] `P4.3-RIGS` — Close bounded asset admission, Molang/controllers, protocol-driven
  poses, skeletal rendering and distinct tick/frame interpolation with native evidence.
  Transactional Molang snapshots reuse cleared arrays and copy assigned slots while keeping
  independent random streams, string ownership and write tracking. Full rendered and hardware
  qualification of animation publication remains open. Ordinary remote players can reuse
  animation layers for part of a tick based on camera distance, including while the camera
  moves unless their scripts read it. Placement still interpolates every frame.
  [Three animation tiers](crates/actor-animation/src/render_frame/schedule/lod.rs) sample
  distant and crowded remote players and mobs every second or fifth frame. Skipped frames draw
  the tick's last sample or its completed pose pair, and state changes sample at once. Actors
  within eight blocks, and poses or layers that follow the camera or frame time, sample every
  frame. Fixed ticks still evaluate every animated rig, and the optional Java pose path is not
  paced. The visual cadence and frame time of a live crowded lobby remain unverified.
  Entity, attachable and skin `poly_mesh` share native parsing, inheritance, UV resolution and
  tessellation order. The rig's vertex capacity skips a mesh that would pass it, and no native
  limit was found in parse or compile, so that capacity remains unverified parity work. The quad
  split diagonal and any native tessellator limit are unverified; so is the native behaviour on
  1.26.60 and later, read only on 26.30 and 1.26.50.26.
  Geometry with matching resolved inheritance chains and identical animation or controller
  definitions across pack files resolve as one. Differing duplicates (the turtle's two `move`
  controllers) still reject the rig: native file load order is unverified.
  Local player leg cycles in both animation modes consume completed physics movement
  and interpolate with its frame fraction, independently of remote actor ticks.
  Linux captures cover third-person running jumps in both modes; other platforms
  and matched native qualification remain open.
  Missing animation roots and unsupported root weights no longer disable other
  compiled clips or controllers on the same rig. Compiler regressions cover player
  definitions and carrier round trips. Native error-handling parity and confirmation
  against the reported server pack remain incomplete; no live replay was performed.
  Shulkers publish their peek and attach-face variables and keep a zero body yaw;
  attach-position snapping, peek-dependent collision bounds and a rendered comparison
  against the vanilla client remain incomplete.
  definitions across pack files resolve as one. Conflicting animation definitions retain
  drawable geometry in an explicit rest-pose fallback, including server-selected clips
  and implicit animated-face controllers.
  Turtle animation and duplicate-definition precedence remain incomplete; the fallback does not
  establish native animation behavior.
  Skin cubes retain signed extents after negative inflation. Rendered qualification of
  server-modified skins, including standard 64-pixel appearances, remains incomplete.
  Pack scripts compile at any statement count and up to their source document's size and the
  stored per-expression operation width. The graphics-mode, pack-setting and
  bone-orientation queries are admitted but read their idle zero: Cinnabar has no pack
  settings or bone transform readback yet. Large initialize and pre-animation programs
  reserve their stored operations beside the ordinary pose allowance, including frame
  replay and ordered world-budget accounting. Loop-heavy scripts, rigs exceeding the
  shared world budget and hardware frame-work acceptance remain incomplete. The large-script
  per-actor allowance has not been verified against version-matched Bedrock behavior.
  Classic and slim skins take the built-in skin pack's models, which are not in the fetched
  pack, so they derive from its `geometry.humanoid.custom` and `geometry.humanoid.customSlim`.
  The slim left leg drops the fetched copy's mirror to match in-game output and the newest
  identified public copy of that skin pack; public copies disagree on this flag, and the target
  version's own `skin_packs/vanilla/geometry.json` is unverified.
  Received classic and slim skins retain transparent body regions, including legacy
  limb expansion. Body-coverage protection stays at local import; matched post-change
  in-game qualification of received transparency remains open.
  Endermen draw their synced carried block, including crossed plants, with its world model
  at the native carried-block transform and the body's light. Its hurt overlay, per-layer
  material, tint and invisible-carrier behavior are unverified. Snow golems wear a carved pumpkin
  until sheared, turning with the head part's own X and Y rotation at the native offset and scale;
  its hurt overlay, invisible-carrier behavior and which part it reads under a controller's
  alternate geometry are unverified. Minecarts publish constructor display blocks, including
  the hopper, and typed custom-display overrides through the carried-block renderer. The
  constructor offsets return when custom display is disabled, including the lower hopper offset.
  Their three-quarter block scale and pixel-offset placement are provisional; exact native transforms,
  directional default states, overlays, invisibility and slope/curve alignment remain incomplete.
  The iron golem and mooshroom additional-rendering layers remain unaudited.
- [ ] `P4.4-LIVE-ACTOR` — Close spawn, movement, rotation and teleport ground-contact
  acceptance, including correct player-origin conversion and frame interpolation.
  Keep visual eye height and the protocol movement offset as separate owned facts.
  Minecart spawn and movement positions share the constructor collision-centre conversion,
  retaining the exact received spawn height. Flat-rail placement has a rendered fixture;
  native client qualification of scaled/custom carts and slope/curve motion remains incomplete.
  Movement retains signed byte rotations and exact network heights through tick and
  frame interpolation. Interaction picks use completed actor steps while pending motion
  remains separate. Remote reset packets snap through the same
  owner as other player moves. Rotation-only player packets preserve active movement
  and body yaw while applying pitch immediately. Normal player moves place directly before
  the first actor tick or when their target terrain is missing, preserving any active lerp.
  Specialized projectile and vehicle movement, other remote-player packet modes,
  stance and riding update timing, partially loaded terrain,
  and matched packet-stream replay acceptance remain incomplete.
  Player deaths hide after their brief sequence while retaining the actor; later
  server flags control visibility through revival. Original Zeqa acceptance remains open.
- [ ] `P4.5-ITEM-ACTIONS` — Close held items, actions, dropped items and viewmodel behavior,
  including remote/local playback and session lifecycle.
  Ordinary third-person items select separate main- and offhand grips, including native
  weapon sprites, the turned-over rod grip and custom-model icon fallbacks.
  Server-defined flat items use the default in-hand tables or a declared
  `minecraft:render_offsets` component in both hands and perspectives, with the first-person
  swing that path uses in every combat profile. Remaining: retail items flagged component based
  still take the retail path (same rest pose, different swing), the options-gated view bob and use
  animations other than eating and drinking are not applied to offset items, the inventory
  player preview ignores declared tables, and winding under negative scales is unverified.
  Field-by-field defaults for a partial component, and how a string value arrives over the
  network, are inferred from the component loader rather than observed on a vanilla client.
  Decorated shield stacks retain their cloth base and ordered banner layers for inventory
  icons, previews and both held hands. Pattern textures follow the active pack and recoverable
  artwork caches. Dropped and framed shields use the authored static model and retain their
  patterns. Custom model-part trees, glint shading, third-person shield idle poses,
  blocked-hit feedback and broader visual acceptance remain incomplete.
  Dropped crossed plants, lanterns, chains, torches, bamboo, coral fans, rails, leaf litter,
  resin clumps, hooks, ladders, lily pads, sea pickles, candles and metal bars use their carried
  sprites; falling blocks retain their world models.
  Implemented dropped sprite families, including amethyst buds and clusters, flower beds,
  shaped plants and eggs, use their carried artwork. Spike icon faces and native transforms
  remain incomplete.
  Other drop classes and native poses remain incomplete. Falling blocks retain their world models.
  Dropped crossed plants, lanterns, chains, ladders, lily pads, sea pickles and powered rails use their carried sprites; falling blocks retain their world models.
  Dropped crossed plants, lanterns, chains, bamboo, coral fans, rails, leaf litter, resin clumps,
  hooks, ladders, lily pads, sea pickles, levers, vines, glow lichen and sculk veins use their
  carried sprites; falling blocks retain
  their world models.
  Dropped crossed plants, lanterns, chains, torches, bamboo, coral fans, rails, leaf litter,
  resin clumps, hooks, ladders, lily pads and sea pickles use their carried sprites; falling
  blocks retain their world models.
  Dropped crossed plants, lanterns, chains, ladders, lily pads and sea pickles use their carried sprites; falling blocks retain their world models.
  Implemented dropped sprite families use their carried artwork; falling blocks retain their world models.
  Ordinary model-class drops prefer carried geometry from matching terrain, with session
  artwork taking priority. Final transforms, tinting and animation remain incomplete.
  Implemented dropped sprite families use their carried artwork; falling blocks retain
  their world models. Ordinary model-class drops use carried geometry matched to their
  terrain source. Dedicated dropped block items share prepared held geometry and texture
  tiles. Admitted session artwork takes priority. Other drop classes, native poses,
  lighting, tint, animation and per-stack model state remain incomplete.
  Placed lectern stands are terrain models; a held lectern draws the same stand and its hand
  pose comparisons remain incomplete.
  Held heads reuse the placed-head meshes and textures; their native hand pose, scale,
  inventory preview and resource-pack geometry acceptance remain incomplete.
  Held copper golem statues reuse the standing entity geometry with their oxidation artwork;
  stack poses, eye lighting and native hand transforms remain incomplete.
  Held maps submit server image updates over runtime pack paper in either hand.
  Received map data remains available for the session; missing map data leaves only
  the arms visible while the shared request is pending.
  Framed filled maps retain signed numeric and decimal-string map IDs, request missing
  images, and wait for image data without displaying their inventory icon.
  Framed filled maps wait for image data without displaying their inventory icon.
  Received framed maps select the full-face rim even without a server map bit. Map and
  text canvas pages grow without moving live pixel rects; the former 16-map ceiling is removed.
  Map growth reserves capacity for every admitted sign page. Artwork reloads that cannot
  retain the cached canvases report an error before publishing the replacement pack.
  Moving-camera map-wall qualification and overflow beyond the atlas texture-side budget
  remain incomplete.
  Native pixel comparisons, custom-paper transparency, narrow-aspect placement, decorations, explorer overlays,
  nondefault inventory icon variants and third-person map presentation remain incomplete.
  inventory fitting and resource-pack geometry acceptance remain incomplete. Inventory head
  textures retain their unshaded brightness; camera, sizing and mob poses still need qualification.
- [ ] Close pickup sound and copied-item flight across immediate server removal with
  a version-matched rendered comparison.
- [ ] Close custom block-item texture resolution, non-cube shapes, tinting, animation
  and matched inventory/held-item presentation. Egg and frogspawn inventory items use their
  carried sprites; remaining special shapes and animation still need matched comparisons.
  Crystal and spike items use their flat carried sprites.
  Framed cube items retain their authored carried faces and three-dimensional geometry at
  native's quarter-block framed cube scale; native's shape-specific framed scales and turns
  and data-driven block display transforms remain incomplete.
  Custom block stacks resolve through the `block_id` StartGame declares when the server's item
  registry omits the block's item; a later mid-session registry drops those derived items, and
  whether that matches native behavior is unverified. Cubes declared with the versioned full-block
  geometry keep their icon and turn their held bottom face; the held rotation is inferred from the
  placed geometry rather than a native carried-block comparison.
  Custom blocks with server placing handlers (`hasPlayerPlacing`, version 1 components) are
  left to the server's block updates without local collision prediction. Full-cube bridge
  targeting uses held placement history independently of that prediction override.
  Matched native packet and rendered comparisons remain incomplete.
  A held repeat that fails locally, such as a bridge cell overlapping the jumping player, sends
  at most one use per clicked block and face per tick, preserving distinct buffered targets;
  native's per-target count of failed held uses remains incomplete and unverified.
  Full-cube custom blocks continue held bridges like vanilla's cube family; whether native
  grants build intention to custom stairs, slabs or other partial shapes remains incomplete
  and unverified, so they keep following the aim ray.
  Held stacks whose wire descriptor names a block state with an aux value that has no compiled
  visual hold that state; a state with no prepared art, such as a turned log or a facing stairs,
  holds its item's base block, which remains an incomplete approximation of native's exact state.
  Framed, dropped and held items try session block sheets, session icons, startup carried
  geometry and startup sprites in order, continuing when construction, extrusion or device
  atlas and mesh admission fails. Selection and upload share the same physical budgets.
  Framed and dropped items compare complete cube-preferred and sprite-only preparations
  using borrowed source costs before constructing artwork. Only selected models copy pixels
  and retain their result. They choose the plan that draws more items, keeping cubes on a tie,
  and count and log omissions. Capacity rejections reuse their decision until the budget
  changes; invalid meshes stay rejected until their artwork generation changes.
  Cache-pressure captures, frame pose comparisons and matched shaped and special-model
  comparisons remain incomplete.
  Hooks, eyeblossoms and pitcher plants use carried sprites in slots and either hand;
  dropped eyeblossoms and pitcher plants remain incomplete.
  Shulker previews apply each face brightness once.
  Lectern previews turn their reading surface toward the viewer.
  Furnace-family previews use their authored carried front faces.
  Dried-ghast inventory previews keep separate body and tentacle artwork.
  Held and dropped dried ghasts keep the world shape, but their tentacles remain incomplete: they
  draw with body art because the shared block item sheet has six tiles.
  Sensor previews retain inactive tendrils and the calibration crystal with independent lighting.
  Shrieker previews retain open inner walls, bone caps and a separate inner floor.
  Large and small dripleaf previews use their distinct carried leaves and stems.
  Small-dripleaf bitmap bounds still clip the overhanging left leaf tip; full silhouette
  acceptance remains incomplete.
  Barrel previews use a closed south-facing pose with authored face mapping and UV turns.
  Piston previews use their carried body textures independently of placed geometry.
  Crafter previews use an idle south-facing upright pose with authored face artwork.
  Shared cube face sheets are bounded coverage.
  Aux-only stacks use base block visuals only when aux cannot select a legacy block state.
  Decoding legacy states without a retained block remains incomplete.
  Firework-star previews preserve their mask artwork and per-stack colors.
  Elytra cells select intact or exhausted artwork from stack wear at the last durability
  point, independently of atlas metadata. Broader animated item acceptance remains open.
  Legacy filled-bucket aux values select their matching named bucket artwork rather than
  treating the aux value as an atlas-array index.
  Redstone-torch icons select lit artwork independently of their placement power state.
  Twisting and weeping vine icons select their stem face independently of the growing tip;
  pointed dripstone and sulfur spike icons select their hanging tip face.
  Pumpkin GUI cubes keep their class-specific front artwork independently of held face
  sheets; jack o’lantern GUI cubes retain uniform texture brightness. GUI-only cube textures
  follow required equipment and held artwork, retaining thumbnails when they cannot fit.
  Held pumpkin cubes use the same canonical class artwork independently of placement
  facing. Their first-person block pose retains the item-space quarter turn.
  Held stairs select that turn from their pinned model family or active stair topology,
  independently of inventory GUI orientation. Rendered stair acceptance remains open.
  Static carried slabs and carpets are centered between their caps while double slabs
  retain their full height. Animated carried materials and rendered slab and carpet
  acceptance remain incomplete.
  Held trapdoors use a centered thin panel with cap artwork and narrow edge UVs,
  independently of placement state. Rendered trapdoor acceptance remains open.
  Held buttons retain their unpressed panel and first-person model offset independently
  of the inventory wall mounting. Rendered button acceptance remains open.
  Held pressure plates retain their thin panel, inset cap artwork and item-space pivot
  independently of floor placement. Rendered pressure-plate acceptance remains open.
  Ordinary held fences join their rail halves at the center and retain post-relative
  artwork. Held bamboo fences retain thicker slats and separate post and rail texture
  regions. Rendered fence acceptance remains open.
  Held walls retain two posts, separate rail halves, position-derived artwork, directional
  face materials and their first-person model origin, including retained block stacks.
  Rendered wall acceptance remains open.
  Ordinary held fence gates retain carried post-cap and rail artwork independently of
  their placed orientation. Held bamboo gates reuse their separate piece regions with
  carried cap and end-face directions. Rendered gate acceptance remains open.
  Bedrock hand rigs shade posed normals in world space and interpolate their combined
  directional and eye light in gamma space. Held block emission supplies a minimum
  light level. Bedrock hand artwork samples original gamma bytes directly; Java lighting
  retains sRGB artwork sampling. Opaque Bedrock hands round gamma output to bytes before
  scene conversion. Bedrock SDR hands blend over the encoded scene attachment, retaining
  gamma-space translucent composition. Broader held lighting and shape acceptance remain incomplete.
  Held mesh allocation uses the available item ID namespace while reserving distinct session
  and map slots. Rendered large-catalog acceptance remains open.
  Chiseled bookshelf GUI cubes show their empty front and authored caps independently of
  placed book counts and the held world model.
  Shared cube silhouette and texture-coordinate acceptance remains incomplete.
  Missing lit block or carried texture entries select pack diagnostic artwork; rendered
  acceptance of these fallbacks remains incomplete.
  Decorated pot inventory sides exclude the texture border; broader pose and tint acceptance remains open.
  Block-model previews cull one-sided rear faces and preserve two-sided planes.
  Terrain-backed GUI meshes retain independently averaged texture levels and choose a
  level from their physical footprint. Projected cube and shaped-block coordinates round
  to half precision after control scaling and placement; their texture vertices use normalized
  unsigned shorts after atlas placement. Tinted and glinting copies retain both formats.
  Opaque terrain-face tinting rounds to encoded output bytes.
  Copper-grate GUI texels retain opaque covered samples after alpha testing,
  independently of control opacity. Broader GUI coverage acceptance remains open.
  Source tiles stay aligned through the retained
  levels; the source allocation retains shaped models alongside the flame page for the
  pinned catalog.
  The hotbar catalog comparison still has open shape, artwork and item-variant differences;
  animated dials and glint also require phase-matched acceptance.
  Glowstone, sea lanterns, shroomlight, froglight and jack o’lantern GUI cubes retain uniform texture
  brightness. The emissive-cube census rejects missing classifications after registry
  changes; partial emissive faces and entries marked incomplete still need acceptance.
  Glass panes use thin plates with separate body and edge artwork in slots and both hands.
  Player previews share the ordinary held model, sprite resolver and material alpha policy.
  Preview face sheets reuse resident artwork, with a counted sprite fallback when new held
  artwork cannot fit. Flat pane artwork remains available as a fallback; metal bars keep
  their flat carried sprites. Rendered glass-pane acceptance remains open.
  Lightning-rod previews select their unpowered upright pose.
  Chorus plant previews show their carried protrusions without changing placed or held shapes.
  Heavy-core inventory previews use their carried scale and screen offset.
  Shelf inventory previews use their carried scale and position.
  Azalea previews keep separate stems and open-bottom canopies.
- [ ] Inherit every base-game image that server `item_texture.json` entries name without
  shipping it. Session icons fall back to the world carrier's terrain layer only when that
  layer is an exact copy of the source image: an untinted image of exactly one 16x16 tile.
  Larger and animated block images, carried-only textures such as `textures/blocks/barrier`
  and the `*_carried` leaves, and UI images still draw no icon; they need base images kept
  at source resolution by path.
- [ ] Draw an inventory icon for structure voids, the remaining pinned registry item
  without one. Copper golem statue previews use the standing pack geometry, oxidation
  artwork and eye layer; item pose metadata remains incomplete. Variant indices of
  1.26.50 legacy icon rows (poplar boats, cushions) follow the atlas order but are not
  confirmed against that client. Registry blocks without a named item (nether reactor
  core, double slabs, wall signs) draw their implicit block item from the first canonical
  state; vanilla uses the block's default state, which is not yet compared per block.

Continuous cosmetic cloth uses shared vertices, fixed-step constraints, world-space
inertia and contacts derived from the drawn body and worn armor. Cloth pins and
mounts retract toward the bare torso and expand to clear equipped chest geometry.
Vertical follow and damping restrain jump and landing motion. Hidden local cloth pauses;
revealing it fits the fabric to the current body and armor without replaying hidden frames.
Equipped motion is sampled only for a submitted world attachment or a visible HUD preview.
Attachment selection, texture lookup and HUD vertex storage are reused on steady frames.
Animated attachment poses recycle storage after readers release their frame, preserving
retained poses. World particle output, actor preparation scratch and released immutable
publications reuse storage, with sustained low use releasing oversized allocations.
Unchanged particle lists skip instance uploads; changed material offsets or replacement
buffers restore the live ranges. Self-collision, world collision, allocation-free fabric and preview particles,
GPU animation playback and hardware performance qualification remain open.
Ground-following pets have per-wearer movement, collision-shape grounding, one-block
hops with checked flight paths and landings, heading-aware animated body clearance,
obstacle steering and distance-driven gait playback.
Idle clips settle into a sit
and optional tricks. Missing terrain freezes the follower; ordinary blockage never
teleports it. Owner teleports reset only onto checked ground. Broader terrain acceptance, swimming,
flight, animation-triggered effects and performance qualification remain open.
Restricted catalog ground effects emit alternating distance-triggered stamps and one-shot
landing bursts for visible wearers. Hidden wearers stop emitting; their remaining particles retire immediately only when
they are also outside the particle view. Visible trails finish normally. Local triggers use
completed movement ticks; remote triggers use interpolated actor movement. Decals require
continuous coplanar collision support and suppress effects at uneven terrain and ledges.
Exact foot-pose timing and broader terrain and remote runtime acceptance remain incomplete.
Paid cosmetic selections use session ownership from the API database and withdraw
on disconnect or revocation. Unowned wardrobe tiles are dimmed with a lock badge
and excluded from pointer and keyboard wear selection; production rollout
qualification remains open.

Equipped cosmetic emitters also run in visible menu and HUD paper dolls using the
shared particle engine and attachment poses. Catalog-wide, in-world interaction
and performance qualification for these previews remains open.
Video customization can hide other players' catalog cosmetics, companions and effects
while keeping the local player's cosmetics visible.

Player name tags use Java's standing player height before pose offsets, independent of
server collision-box changes. Other actors retain their published label height. Actor
scale resizes the box, with its minimum extent, and not vanilla's 0.7-block clearance
above it.
Name-tag budgets admit on-screen bounds before their caps, favor nearer labels and
keep cosmetic labels complete. Ordinary on-screen anchors skip text measurement for
visibility. Atlas text retains formatting and line slots, with guarded cell edges and
repacking before UV publication. Capacity repacks reuse unchanged line pixels; font
and palette changes invalidate them. Rejected label bounds stay cached independently
of shared text layouts. In-world visual qualification remains open.
Video customization exposes persisted name-tag background opacity from 0–100%, with
the existing opacity as its default. Text opacity is unchanged; explicit mod background
colours retain precedence. Windows headless checks at 1280×720 and scale 1 cover
0%, 25% and 100% output, slider input, settings re-entry and persistence; other
platforms and display scales remain unverified.
Name tag colours compose after Enhanced and shader-pack world effects with the scene's
depth, and translucent plates use over-compositing for scene alpha. Coplanar shadows
and glyphs share the anchor depth to avoid rounding speckle. Local cosmetic
colour selection uses actor identity. In-world visual qualification remains open.
Upright player name tags keep Java's standing height before pose offsets; swimming,
crawling and gliding players use their live height. Other actors retain their published
label height. Tag eligibility uses always-show metadata or the shared crosshair pick.
Camera distance controls server render limits and score range; passenger mounts keep
their name without a score line. Depth testing honors sneaking and the nameplate flag.
Matched rendered-frame qualification remains open.

Modern lingering effect clouds draw the potion emitter for non-dragon profiles and
carry their packed effect color into its RGBA variables. Potion clouds emit every two
ticks; dragon breath retains its five-tick emitter. Legacy emission and matched
rendered-frame qualification remain open.
Legacy LevelEvent particle selectors use the active target's named type contract;
colored falling dust and all three spell selectors retain their packed RGBA data.
Matched post-change dust-trail and spell-rainbow frames, and broader particle visual
qualification, remain open.
Cutout particle materials retain sprite coverage independently of tint alpha, so
zero-alpha RGB gradients in native redstone dust and explosion definitions reach
the draw list. Blended and additive materials retain authored alpha. Regressions
and local pack definitions pass; matched redstone-ring/trail and white-cloud frames
remain open. See [particle materials](docs/reference/particle-materials.md).

Feed actor events scatter crumbs of the fed item at the target's eating position for
every item, including animal food players cannot eat. Drinks scatter nothing, and the
local player's own food scatters only from its predicted bites. Matched native captures
of animal-feed crumbs and of remote drinking remain open.

Actor art keeps its alpha when every material drawing it alpha-tests, or any blends or
lights by it; otherwise alpha rounds at 0.5. Generated declaration states cover the
pinned entity material vocabulary except cushion. They preserve emissive body and
invisible-eye alpha, culling, blending, depth comparison and target-channel writes.
A non-emissive alpha-tested colour mask (the `cat` material) rejects only zero alpha, so
tamed cats keep their low-alpha fur, and such materials never use alpha to coverage;
emissive masks keep the emissive alpha tests. The collar dye
weights these masks carry remain unverified. These states are provisional (older
declaration, current behaviour unverified);
current shader and rendered-frame qualification remain open. Cushion retains
provisional rounding until its declaration is available. Invisible body and eye
layers require the actor's render-when-invisible flag; material flags do not bypass
that visibility gate.
Frames with Equal-depth actor overlays keep actors on native rendering so pack
vertex transforms cannot separate their depth surfaces. Paired dissolve materials
retain their dedicated renderer contracts; applying their generated states to held
and worn presentations remains incomplete.
Each rig geometry routes to the texture its own selection draws, else the default
branch. Material arrays and ternaries retain one decision tree per authored rule;
last-match bone ownership partitions layers without repeating selector expressions.
Whole-model selectors retain one controller layer and evaluate each decision once,
after activation and before authored part visibility. Bone material bindings preserve
that selection on unbound bones; material-only bindings load installed entity definitions
and their referenced resources. Render-controller expressions share frame dependency
analysis, keeping camera-driven choices live between ticks.
Unresolved selector members and choices lacking required controller textures draw nothing;
actor presentation preserves that outcome without substituting the base body, while unavailable
artwork retains its fallback. Valid sibling choices retain their own material and bone ownership.
Per-bone selector admission and in-world qualification remain incomplete. The samples
omit the iron golem's body controller; it is completed from the pack's default controller until a
pinned pack defines it.
Thrown tridents draw their pack model placed by the native flight rotation, with the
item foil when enchanted. A trident with a present owner draws vanilla's loyalty rope
strips, growing two segments for each tick it returns. Actors publish the native
`variable.is_brandishing_spear` and `variable.charge_amount`: an item with the spear use
animation brandishes while used and charges over ten ticks, and a non-player mob holding
a trident brandishes it while it has a target, so the pack's third-person
`brandish_spear` raises the arm. The rope's native material, a pack-renamed
`loyalty_rope` texture, the native trident material and light sample point, pole-only
bone selection and abstract-arrow motion seeding for tridents remain incomplete.
A brush used on a block succeeds on any block nothing else takes, as vanilla's
`BrushItem::_useOn` does: the use-on predicts success without a swing, repeats on the
held build schedule, and starts the brush's local held use, which button-up releases.
Actors using a main-hand item with the brush use animation publish the native
`variable.is_using_brush`, so the pack's third-person `brushing` pose sweeps the brush.
The brush's 200-tick use duration is observed on BDS 1.26.61.1; its native registration
is unverified. A local brush stroke on a block sweeps vanilla's brush dust (particle
type 86) off it once its 8-tick effects cooldown has passed: the block destruction
effect at the stroke's hit, textured and tinted from the brushed block, with the
terrain effect's top-face or side-face intensity, speed and radius. The native
first-person brush sweep (`ItemInHandRenderer::renderFirstPerson` use animation 12,
whose translations, tilt, time divisor and angle offset are unread), a server-flag
start of a brush taking its use duration, and the native `variable.is_holding_spyglass`
and `variable.is_tooting_goat_horn` flags (their items' use-animation registration is
unread) remain incomplete.

Feeding a baby animal arrives from vanilla BDS as actor event 57 followed by event 60 with
zero data; event 60 now draws the vanilla crop-growth (bone meal) effect at the baby's
mid-height. This is provisional and incomplete: the effect choice rests on pmmp's protocol
description ("green particles, like bonemeal on crops"), and the native effect, origin,
count and any repetition still need a version-matched vanilla client capture. BDS sends no
event 76 when a fed or event-driven baby grows up, so that event still draws nothing.

Remaining qualification includes attachables and custom item models, action/use timing,
projectile interpolation and shake, sleep/mount poses, name tags (including over
oversized server cosmetics), capes, shadows,
particles and equipment materials. Preserve existing accepted Java animation/cape/name-tag
and combat-visual deviations described in [AGENTS.md](AGENTS.md).

See [actor animation clocks](docs/reference/actor-animation-clocks.md),
[projectile rendering](docs/projectile-rendering.md) and
[presentation ownership](docs/architecture/client-presentation.md).

## Phase 5 — Interaction, inventory and UI

Entity-backed storage stays open when hurt and closes beyond the user-selected
11.5-block distance from the window's actor, falling back to the recently interacted
actor for unresolved or local-player owners. Admitted attacks retain this association
for desktop, controller and touch input. Live testing confirmed the Hive shop
behavior on Windows.
The interaction association, native distance, tick timing and missing-entity behavior
remain unverified and do not close the inventory parity gate.
Virtual containers open, refresh and close through the storage window, with slot and
title bounds taken from the vendored 1.26.70 codec. Native close-handshake causes,
duplicate-session handling and live server qualification remain unverified and do
not close the inventory parity gate.

Implemented: [chat, HUD and scoreboard state](crates/ui/src/lib.rs),
[UI runtime and server forms](crates/client-ui/src/ui_runtime.rs),
[inventory prediction and crafting](crates/inventory/src/lib.rs), and
[menus and settings](crates/client-shell/src/menu.rs). The boxes track full acceptance
across these existing features; they are not a list of missing screens or systems.
Multi-action inventory requests retain intra-request stack references for partial
moves and gathers. A pinned Gophertunnel wire check covers partial moves only.
Gather wire evidence and live shift-move, gather and follow-up drop qualification
remain incomplete.
Built-in armor retains its equipment slot when the registry sends an empty compound
named after the item. A version-matched retail equip packet comparison remains unverified.
Outgoing chat uses the session's login name and XUID. Server-authored actor names
remain available for local presentation and text resolution. Incoming 26.70 Managed
Chat rows mark supplied names as unverified and omit account IDs. Filter Profanity
selects the decorated redaction when available. Signature verification, room visibility
and matched filter behavior remain incomplete. Signing outbound chat on a managed session, and dropping legacy Text chat
there as vanilla does, remain incomplete; sending still uses authored Text packets.
Open chat follows incoming messages while at the bottom and preserves a surviving
message's position while reading history, including wrapped rows and history eviction.
Version-matched native scroll acceptance remains unverified.
Incoming messages retain complete resolved text in HUD notifications and open
history instead of using the compact-label byte prefix. Synthetic multiline and
translation regressions and inspected CPU snapshots cover both paths; contributor
gameplay captures show a previously truncated server guide footer in HUD chat.
Empty display-objective packets clear their slot; scores remain only while another
display slot references the objective.
Text-packet popups no longer replace SetTitle action bars. Ordinary popups use the
item-text factory, while jukebox notifications keep their own text and factory clock.
Both use the native two-line text and control names, and spectators do not see them.
Empty selections keep popups dismissed after a newer item name supersedes them.
Ordinary popups retain the existing HUD text budget.
Clocked HUD controls recreate after a completed destruction animation when their request
clock advances.
The `ItemText` HUD element gate, the native popup background, matched native popup
lifetime, selected-item precedence and simultaneous HUD-frame qualification remain
incomplete.
Action-bar controller inputs remain until explicit clear/reset so server controls
without fade animations retain their text. Authored fade animations remain in control
of visibility, and a new factory creation clock revives a previously destroyed control.
Each action-bar request starts fresh factory bindings, including when text and creation time repeat.
Tip-text controller inputs likewise remain until explicit clear/reset, so server controls
whose pack removes the native fade keep their text. Authored tip fade animations remain in
control of visibility.
Reloading packs mid-session keeps what HUD bindings latched in controls the new packs declare
as before; a new session starts them fresh. The matched retail comparison remains unverified.
Matched native controller timing and rendered server HUD qualification remain incomplete.
Gameplay mouse capture resumes after focus or occlusion returns when it was active
before switching away. Screen ownership and focus-loss input clearing remain in effect;
OS Alt-Tab acceptance on macOS, Windows and Linux remains incomplete.

- [ ] `P5.1-UI` — Close pack-driven UI, bounded text/draw work, formatting, scaling,
  safe areas, focus/navigation and keyboard/mouse/controller/touch acceptance. Prove
  stable retained resources and correct supported DPI/aspect behavior. Labels share primary/backup
  face selection across measurement and painting; broader text acceptance remains open.
  Sliced image backgrounds share physical pixel edges so translucent joins do not
  blend twice. [Slice-grid regressions](docs/reference/ui-sprite-seams.md) cover DPI,
  animation and cached translation. An in-game Cinnabar comparison confirms the
  HUD's dark slice seam is removed; broader matched native frames remain open.
  Oversized bitmap glyphs preserve label line boxes and text baselines while their ink
  overflows vertically. A matched single-line in-game comparison confirms unchanged icon
  size, aligned text baselines and a common background height; broader text acceptance remains open.
  Glyph sheets need only 16 pixels per side and are cut into whole-pixel cells. Vanilla measures
  uneven sheets that way but draws exact sixteenths of the sheet, so drawn cells can shift by
  less than the leftover pixels; matching that sampling and a native comparison remain incomplete.
  Server glyphs keep their source pixels in up to two pages of 4096² and upload each glyph when a
  frame draws it, into two atlases of at most 1024² that evict the least recently drawn rows. A
  frame needing more glyphs than those atlases hold leaves some out; cells past the two source
  pages, or over 1022 pixels, are also left out. Each bitmap font keeps at most 64 MiB of cropped
  RGBA pixels (16 Mi texels, or 256 full 256-pixel cells) and loses every later cell. These cases
  are logged and remain incomplete parity, as does the 16 MiB file cap. Sheets decode beside
  the join, and loading completes only once the join's glyph widths are final. A live reload keeps
  the old glyphs until the new ones are ready, then swaps them in one step. In browsers one large
  sheet, or the final packing, is still a single uninterrupted step, and the font merge at install
  stays on the main thread. `join_part_timing` with real server packs, compiled test results, frame
  captures, phone and browser memory, a matched native width and placement comparison, and
  loading-completion timing against retail Bedrock remain unverified.
  Unmapped cursor-following buttons pass held-stack presses through to inventory and
  container backgrounds, allowing outside clicks to drop items.
  Mouse presses on a catalog scroll view's touch-drag mapping reach its background's
  destroy-selection action; touch-mode views and explicit pack press mappings retain ownership.
  Native closed inventory binding, text measurement and layout run on a worker. Closed frames
  serve a fixed allowance of texture metadata queries, and opening finishes pending work
  before painting. Revision checks retain prepared results until their sources change.
  Browser preparation and hardware warmup and first-open qualification remain incomplete.
  Resource-pack UI documents keep the lowest file's namespace, ignore `null` members, run
  `modifications` deepest control first after the file merges, and rank UV-mapped textures by
  pack layer. A retail comparison of the same multi-pack stack remains unverified.
  Child control keys expand every `$var` from the enclosing scope before the name and `@base`
  split; a retail comparison of such keys remains unverified.
  Factories, templated grids and slider step marks create every item up to the shared
  bind node budget; retail behavior at extreme counts remains unverified.
  Rounded JSON-UI chrome supports bounded analytic box shadows with cached geometry;
  full menu visual and hardware frame-work acceptance remains open.
  Aseprite flip-books rescale `uv_size` by the sheet's real size over its `meta.size`;
  the retail comparison with a resized sheet remains open.
  Render-gated animations on textured controls hold at their start until the image loads or
  fails; the retail comparison with slow-loading artwork remains unverified.
  Profile banners and the Create World preview use prepared perspective views of the
  fetched panorama, with featured screenshots and saved-world thumbnails taking priority.
  Optional panorama views use the capacity left after other UI textures; budget fallback
  preserves existing artwork.
  Broader menu visual acceptance remains open.
  Mods use explicit open, close and toggle requests for their panels; the latest opening owns
  input and closes other panels. Panel content rejects the removed shortcut metadata.
  Play tabs switch with `[` / `]` and the bumpers, as Bedrock's view-scoped
  `button.menu_tab_left` / `button.menu_tab_right`, with keycap hints beside the tab bar.
  Incomplete: stopping at the first and last tab is unverified against native, and the
  bumper hint always reads LB / RB rather than the connected controller's own glyph.
  Packet reactors use grant-gated panel and physical-input imports; hardware acceptance
  remains pending.
  Client-owned panel collections support bounded five-column card grids with
  item-scoped expressions, vector artwork and one-time guest requests to reveal filtered
  items without rebuilding the catalog; hardware frame-work acceptance remains open.
  Menu Cancel (`key.menuCancel`) is a remappable keyboard and mouse control that defaults to
  the mouse Back button, as in vanilla. It cancels menus, containers, the bed screen, chat
  popups, forms, player mod views, signs, credits, mob effects and emotes beside the fixed
  Escape and platform Back keys, and its keyboard binding yields to focused text boxes;
  binding capture still accepts the button. Remapping another action onto its control unassigns
  Menu Cancel, and its untouched default yields to a saved action on that button. Resetting the
  Menu Cancel row restores its default and unassigns the saved rows holding it. Vanilla unassigns
  duplicates from every row in the layout on both remap and row reset, while Cinnabar's other
  rows can still share a control or refuse the reset. Vanilla's handling of a keyboard Menu Cancel inside text boxes is unverified, and
  cross-platform device acceptance remains incomplete.
  Controller Start opens pause in a world, unless another screen owns input or a gameplay action is bound to
  it, and resumes from it, as the 1.26.50.4 `pause_screen.json` maps `button.controller_start` to
  `button.menu_continue`. Physical controller acceptance and vanilla's handling of a rebound Start are unverified.
  Signs, command blocks, server forms, data-driven forms, emotes, mob effects, chat and inventories take keyboard
  Signs, server forms, data-driven forms, emotes, mob effects, chat and inventories take keyboard
  and pointer input as the frame's owner: the scene on top when the frame began, while it stays on
  top. The architecture gate rejects a screen system that reads input without it. The reference
  client delivers input to the top scene and scenes that always accept it, and it applies screen
  pops in its stack update; where that update falls among a frame's input is unverified, so the
  closing-frame fence is Cinnabar's choice. Launcher menu input, mod panels, consent and modal
  input still use their own checks because they aren't routed through the scene owner yet. Touch and
  gamepad device acceptance of the owner remains incomplete. Server form text boxes decide Ctrl and
  Command edit shortcuts from the modifiers held at the end of the frame and skip them for a frame in
  which Alt was held, so an Alt release followed by Ctrl+V within one frame types `v` instead of
  pasting; per-press ordering of modifier changes within a frame remains incomplete.
  Server forms read the device last used as `$mouse`, `$touch`, `$game_pad` and
  `#is_using_gamepad`. An open form resolves again when it changes, while the reference client
  appears to choose the `$` variables only when it creates or reloads a screen. `$pocket_screen`
  stays false because there is no UI profile option, gamepad presses still reach form button
  mappings as keyboard input, and the retail comparison is unverified. The gameplay router can
  still report a connected but idle gamepad while a screen is open.
  stable retained resources and correct supported DPI/aspect behavior. Tiled images
  retain full coverage with bounded repeat geometry across cropped regions and sliced
  borders; large collection admission and hardware frame-work acceptance remain incomplete.
  stable retained resources and correct supported DPI/aspect behavior. Form JSON
  container parsing and cleanup use heap stacks and accept line/block comments.
  Form display strings retain ordinary long literal and translated text separately
  from chat byte budgets. NPC dialogue display strings accept any component count
  that fits their bounded packet field, since Bedrock's NPC text component limit is
  unverified; they keep the shared 16-level rawtext depth limit, whose Bedrock value
  is also unverified. Structured text keeps its component/depth validation limits;
  extreme structured-text and live rendered-form acceptance remain open.
  The per-form expansion budget (`MAX_FORM_TEXT_EXPANSION_BYTES`), shared by all display strings
  and their nested arguments, is an unverified parity bound.
  Labels lay out up to `MAX_LAYOUT_TEXT_BYTES` (256 KiB) and `MAX_WRAP_LINES` (65,535 lines).
  Longer text ends early, and Bedrock's own limits there remain unverified.
  Tiled images retain full coverage with bounded repeat geometry across cropped
  regions and sliced borders; large collection admission and hardware frame-work
  acceptance remain incomplete.
  Server UI textures larger than a 256-pixel page, and smaller ones the eight shared server
  pages have no room for (a page holds one 128-pixel square icon), each draw from a dedicated
  slot: 32 slots for images up to 512 pixels and 4 up to 1,024, allocated in groups when first
  needed. Larger images draw from the original-image sheets. Nothing drawn earlier in a frame is
  evicted by a later screen; idle images leave least recently drawn first, and slots empty on a
  pack reload or session change. A shrunk image moves to a full-size slot once one goes undrawn
  for a whole frame. Vanilla loads each image as its own texture, so the bounds that
  remain are incomplete parity work: a fifth 1,024-pixel image shrinks to 512 pixels, large
  images past the 36 slots shrink to a 256-pixel copy, images with no slot or page left are
  counted, logged and not drawn, and original-image sheets stay resident until the pack changes.
  Slot memory and upload cost on phones and in the browser are calculated, not measured, and the
  comparison with retail is unverified.
- [ ] `P5.2-HUD` — Close received text, titles, actionbar, toasts, survival/status HUD
  and lifecycle behavior without leaking UI-owned input into movement.
  Server locator packets now reach session-owned locations and the pack-positioned bar
  in Survival and Creative, with explicit hiding and temporary XP display. Locator
  distance-dependent icons, legacy color selection, tracked-actor fallback behavior,
  XP/anvil/enchanting timing and exact projection remain provisional and incomplete
  pending native-reference and rendered-frame acceptance; they do not close this gate.
  Server language values decode newline and backslash escapes before text arguments
  are inserted, preserving multiline HUD text. Broader HUD acceptance remains open.
  The HUD vignette draws with Fancy graphics from smoothed ambient light, sleep and a
  control's `opacity_override`. Its ambient light reads the sky light at the camera, where
  vanilla averages the drawn chunks that sky light reaches; it fills its control, where
  vanilla fills the screen; and what advances vanilla's sleep value is unverified. These
  and the retail visual comparison remain incomplete.
  Finite notification toasts emit their [interface sound](docs/reference/toast-audio.md)
  once when their queued presentation begins. Native sound timing and matched live
  achievement notification acceptance remain incomplete.
  Titles, subtitles, the action bar and non-raw chat replace `:_input_<binding>:` with the
  bound control when they arrive, and `:_gamepad_<button>:` with the Xbox emoticon after the
  A/B and X/Y swap options; then listed `:name:` emoticons become private-use glyphs. Keys
  keep their controls-screen names, while mouse buttons and gamepad controls use their
  emoticons. Vanilla reads its emoticon list from the game's own `font/emoticons` file and
  draws it from built-in glyph pages, neither of which the fetched pack has. Cinnabar lists
  only the 16 Xbox and 3 mouse emoticons and draws them with original art on page E0 beneath
  pack glyph pages. Named label faces draw pack sheet glyphs they lack, ahead of their
  shipped fallback, at the default font's size; whether vanilla's named fonts do is unverified. The code points follow
  community documentation and are unverified against the game's list. Other vanilla emoticons, a pack's own `font/emoticons.json` (its
  code-point key is unverified), left-stick direction tokens, the light-variant tokens, touch
  icons (touch still names the keyboard bindings with text) and the vanilla key-name table
  are not implemented. These remain incomplete.
  JSON-UI `font_type: "smooth"` labels now select the shipped Noto Sans carrier
  (`make font-smooth-assets`) instead of the default face, with pack sheet glyphs and then
  Sans for characters it lacks; a missing carrier keeps the default. Smooth sizing has no
  matched native capture yet, so live acceptance remains open.
  The HUD paper doll retains its source geometry and samples its own GPU bone palette while
  a screen shows another player renderer. Animation keeps the HUD topology and texture pages, and
  a frame where only the doll moved publishes new bone poses without building the HUD;
  broader HUD and hardware frame-work acceptance remain open.
  HUD paper-doll controls retain independently evaluated player-controller layers, authored
  bone translations and camera-driven repeated UVs. Model coverage may extend outside a
  control while retaining its ancestor clip. Selected source artwork shares the UI catalog's
  existing texture-layer and byte budgets. Base item cubes, equipment textures, held artwork
  and actor flames share a fixed reservation of GUI model-atlas pages. A pack that overflows it
  still starts: equipment is placed first, cubes keep their thumbnails, held items their sprites,
  and the HUD doll omits flames or an unplaced armor texture. Sizing the atlas from its content
  within the device's texture-layer and byte limits remains incomplete. Declared pack-relative
  image paths and session player skins retain independent controller layers. Other entity
  material modes and menu-controller layer acceptance remain open.
  Named model-part hierarchies preserve transparent depth masks while retaining animation indices.
  Controller overlays and material face culling remain independent from repeated source bounds.
  Live player controls consume UI-context controller layers, part visibility and held-item
  visibility, including secondary artwork on controller-owned geometry. Held attachables evaluate
  their own controllers and animated bones in UI context and share owner-bone placement with
  world equipment. Ordinary held meshes retain their item-bone placement and main-hand scale.
  Menu fallback and level-view paper-doll contracts stay separate.
  A screen's live player renderer draws the same animated actor from its own palette, the
  head subtree turned toward the pointer. It replaces the head's orientation rather than
  re-evaluating the actor with native's overwritten rotations, so Molang that reads the look
  rotation still sees the world's; that remains incomplete. Rendered and hardware
  acceptance of the second palette remain open.
  The Mob Effects binding (default Z), controller View button and touches on the painted
  effect icons open the pack's mob effect screen while
  the local player has an effect, listing iconed effects in id order with potency and
  `M:SS` or infinite timers; Escape, Back, the binding and its close button dismiss it, and
  damage closes it. Controller View prioritizes actionable toasts. Touch hit bounds follow
  the painted effect artwork, including pack placement and clipping, and survive retained
  paints. Foreground touch controls and mod buttons keep their presses when they overlap
  effect artwork. Native touch hit-area and toast precedence qualification, the opening guard's
  unidentified player check, close-button hover, list scrolling and target-device acceptance
  remain incomplete.
- [ ] `P5.3-CHAT` — Close history/autocomplete, formatting, bounded UTF-8 editing,
  clipboard, submission prefixes, command editing, rate limits and session/FIFO routing.
  Verify third-party receive/send and disconnect behavior.
  Bedrock Chat Input rests completions on the input bar through a built-in pack
  override. The native grid rule that does this in vanilla's full-height
  `chat.auto_complete_panel` is unidentified, so server-restyled chat screens
  still list completions from the top, and vanilla's `...` row for a truncated list is
  not drawn.
- [ ] `P5.4-SCOREBOARD` — Close objective/score and boss-bar create/update/remove,
  ordering, display positions, styles and stacking alongside titles/actionbar.
  A server pack that authors any `scoreboard` control patches vanilla's sidebar, whose
  backgrounds follow the text-background opacity setting; other packs keep the Java sidebar.
  A pack HUD that reuses the row templates without authoring that namespace still gets Java
  rows, and a side-by-side retail comparison of pack-restyled sidebars remains unverified.
- [ ] `P5.5-INTERACTION-COMBAT-INVENTORY` — Close targeting, mining/cracks, placement/use,
  combat, hotbar selection, stack/network-ID reconciliation and container/crafting
  prediction, acknowledgements, rollback and stale-session behavior.
  Native block requirements now cover every catalog identifier, including no-tool
  beds; recipe tags share the pinned native catalog. Custom block mining reads the
  client's float `value` and item-specific overrides for every admitted state.
  Malformed item entries never match, and conditions the client reads as zero keep
  the base value; item-tag filters compile during session preparation for
  allocation-free evaluation, and an unsupported filter matches no item.
  Client-authoritative breaks retain admitted tool wear and its legacy response
  identity, so later breaks use the updated slot and rejected changes can roll back.
  Mining uncertainty leaves known physics and local placement prediction usable.
  Mining states use separate storage and admission, preserving the physical state budget.
  Complex Molang conditions, item-tag scripts and live custom-block mining acceptance
  remain incomplete.
  Server items' `minecraft:digger` speeds replace tool speed and harvest for blocks
  matched by name or tag query; as in Bedrock, a descriptor without states that carries
  a tag query matches by tags, even beside a name. Native block tags other than the pickaxe, axe, shovel
  and hoe destructible tags are not carried yet. Serialized state restrictions compare
  the target's prepared values in both palette modes. Unknown native tags and unsupported
  queries stay unresolved, including under negation, and fall back to hand mining.
  Custom tag sets stay unresolved when decoding drops entries. The decoder's 256-tag
  and 256-byte tag limits are implementation bounds; removing them remains incomplete
  parity work.
  Complex legacy aliases, full native tags and general Molang remain incomplete.
  Item registries keep every entry: a network ID repeated for a different item goes to the
  later entry, as Bedrock maps IDs in packet order. Which components win when one
  identifier repeats with different non-empty components is unverified (the later entry
  is kept), and an identifier repeated under a second ID still keeps both IDs.
  Digger tag programs are prepared off the frame thread at bootstrap and registry
  replacement; replacements retain only active queries and session retirement drops
  pending preparations before a new login.
  Destroy rates read ground contact from before the tick's movement. After a multi-tick
  block, the next start lands on the tick the 250 ms destroy deadline is reached, and a
  held Creative destroy repeats on the tick after it. Its moving check reads the tick's
  resolved displacement, so standing on the ground does not count as travel.
  Sword/shears speed rules,
  effective item durability and live mining acceptance remain incomplete.
  Block-action carriers retain every accumulated action in tick order.
  Server-requested local swings retain their source and echo after inventory authority
  when the arm guard admits them; unknown-source parsing, matched live ordering,
  transport-batch acceptance and effect modifiers on authored item swing durations remain incomplete.
  Recipe-book placement, availability and auto-crafting share exact ingredient allocation;
  each ingredient draws from one concrete variant. Missing grid ingredients and their
  result use distinct ghost cells in both renderers and retain hover names.
  Smithing trim recipes use the server's TrimData ingredient mappings to preview and take
  a decorated base stack, retaining its damage, enchantments and other user data. Identical
  trims offer no output; re-trimming changes only the trim. Matched native request timing
  and broader workstation acceptance remain incomplete.
  Shield recipe results retain their blocking timestamp in recipe admission, predicted stacks
  and result declarations. Advertised banner application recipes match current workbench inputs
  and preserve their output data. Patterned rendering, matched input/packet timing and broader
  crafting and container acceptance remain incomplete.
  Two damaged, plain copies of one durable item in the grid preview and craft a fresh repaired
  copy through the advertised repair recipe when no other recipe matches. Undamaged pairs,
  enchanted or named copies, copies differing in metadata and items declaring
  `minecraft:repairable` still craft nothing locally; the predicted result shows no durability
  bar. Matched native behavior for these remains incomplete.
  Shift-double-click transfers keep the cursor unchanged within one stack-request batch.
  Transfers exceeding the wire action budget still need deferred multi-batch handling;
  matched transfer timing and broad custom-container acceptance remain incomplete.
  Hover reports and actor use share the attack's game-mode actor cap. Like native, hover
  reports the same actor again after each actor-data update for it.
  Actor rays use loaded collision defaults, authoritative dimensions and scale, and
  constructor pick radii. Attack, use and hover preserve the selected world intercept.
  Ordinary actor picks retain the frame's ticked camera-actor position for the final pick-range trim.
  Remote actors share local simulation ticks. Advancing on elapsed time during local
  pauses is provisional. Parity across pauses and resumption remains incomplete.
  Hover precedes held equipment and movement for its tick.
  Actors and blocks on the crosshair ray resolve to one target within the game mode's attack
  range; the matched retail comparison of its boundary bands remains outstanding.
  Matched server-box packet acceptance remains incomplete.
  Desktop input retains every transition in a complete arrival batch, including
  repeated attack taps. An actor attack swings before and after its transaction. For 200 ms
  after an attack, an air use or a Survival touch miss, presses drop the leading swing and
  cannot start a destroy or a use. An actor hit with an item on attack cooldown reports a missed
  swing in place of the second swing. Servers can start and end item cooldowns, without a matched
  retail comparison. Incomplete: vanilla reports a held touch miss.
  Held mining and placement follow the latest hand-action
  press; releasing a button does not resume an older held action. Item charging
  retains its separate use-button handling. Refused interaction admission and
  comparative combat animation/audio latency acceptance remain incomplete.
  Trading screens admit server offers and support purchases with manually placed inputs.
  Automatic ingredient filling, trader experience, restock and demand-price transitions,
  classic preview rich tooltips, and full item/container acceptance across trading layouts
  remain incomplete.
  Equipment tooltip stats still lack native captures confirming line order, colour and the
  knockback resistance unit, and native acceptance for each equipment family.
  Shulker box tooltips list their first five stored items and count the rest. Stored items under a
  numeric ID, or under a retired name missing from the client's alias table, are left out as
  unknown. The selected-item label does not list contents yet. A matched retail tooltip capture is
  still missing.
  Actor-backed storage menus keep every cell up to an implementation bound of 1,024, not a
  verified native limit. Stack requests for cells above 255 send the low byte with the stack
  network ID, normal transactions send the full cell, and each response entry means the next cell
  its request predicted with that byte; a server's handling of those responses is unobserved. Stack
  hover text appends plain lore lines, up to the existing 32-line cap; JSON text-object lore is
  shown raw.
  Pack radio tabs over storage cells select locally by forced or named-collection index; a member
  with neither stays a cell click, where native checks its own component. The selection replays
  only for groups drawn on the previous frame, so a group that reappears shows its default for one
  frame. Native holds this state per component, and moving to that closes both gaps.
  A press on a pack's auto-place button still sends a take, whose equivalence to native's request and per-frame cost
  at 1,024 cells remain unverified.
  Actor-use transactions precede held item use when component, held-item, offhand and
  equipment-enchantment facts rule out every possible offering of an unmodified retail
  item; only components the client maps to interactions can offer one. Actors with a
  native interaction override (piglin, villager_v2, leash knot) or native component
  (tripod camera), modified
  items, missing behavior sources and unresolved filters, ride, trade, container, leash,
  balloon, sit and trust callbacks retain conservative interaction handling.
  Game-rule and property filters, item-tag conditions, dynamic group activation, ride
  eligibility metadata, leash/balloon state and matched in-world interaction acceptance
  remain incomplete; this correction closes no interaction gate.
  Block-item purchases await an authoritative result preview to retain its block identity.
  Adventure mining and placement follow the held item's CanDestroy/CanPlaceOn list, or
  PrivilegedBuilder with an empty hand, before the Build/Mine grant. Denied block presses
  report DenyDestroyBlock, an Attack swing, an abort and a missed swing. Creative presses
  with a no-break item report their destroy request, start and abort. Both keep existing
  mining cancellation ahead of the refusal. The highest allow or deny marker at or
  below the edited cell governs its column: allow waives the Adventure list rule without
  granting Build/Mine, deny admits only marker authority, and the WorldBuilder ability or
  Creative with the OperatorCommands ability also edits the markers themselves. Server world
  changes are not gated. Immutable-world off,
  border blocks, the refusal effect at the block centre, the destroy check's pre-scan
  block bypass, scanning past unloaded cells and live mining acceptance remain incomplete.
  Server items whose `minecraft:shooter` draws start a held use that release ends;
  shooters with ammunition entries or `charge_on_draw` remain incomplete.
  A food or drink item that declares a zero use duration takes the standard 32-tick consume time,
  as Hive's custom potions need; native handling of a zero duration remains unverified.
  Fishing rods predict a fresh-press swing and choose cast artwork from live hook ownership.
  A hook's fish-position, bite and tease events draw the native trail, bite and tease
  particles and play the bite splash. The bite's client-side downward hook impulse is not
  applied, because hooks follow server movement without client motion; in-world comparison
  with a native capture remains incomplete.
  Items with a registry `minecraft:seed` rule predict planting on a declared block's
  declared face into air: the swing, consumed item and the crop's default state, repeating
  while held. As in vanilla, placement and planting sounds come only from the server's
  `place` level sound event; the client voices no local copy. Successful placement
  consumes the press before edible items can start their air-use fallback; failed
  attempts still allow eating. Matched
  native and after-fix in-world planting/eating captures remain outstanding. Solid-surface
  planting on undeclared blocks and legacy block-name aliases such as `grass` remain
  incomplete.
  Line anchors follow the rendered built-in sprite tip; replacement-art tips, custom attachables
  and exact cast/retrieve cadence remain incomplete.
  Furnace quick moves retain admitted fuel facts for canonical-empty item descriptors;
  explicit server fuel declarations keep priority. Named station responses retain
  accepted stacks at their window indices. Broader custom-fuel and matched server
  acceptance remain incomplete.
- [ ] `P5.6-FORMS` — Close modal/menu/custom form navigation, validation, cancellation
  and responses, including server-pack definitions, structured text, custom controls,
  scaling and image/layout behavior against matched native views.
  In server forms, every size or offset animation whose length ordinary placement owns drives
  layout, clipping, culling and hit regions, including events, resets, loops, destruction,
  render waits and channels mixed on one control. Anchored offsets, widget- and pointer-owned
  controls and everything under them stay on the paint path; their layout composition remains
  incomplete. The HUD, its crosshair overlay and toasts use the same layout path, and a data
  update keeps running animations in place. Containers, chat, menus and mod surfaces still
  animate size and offset at paint. Space freed by `destroy_at_end` is not yet given back to
  its stack. `%cm`/`%sm` and keyword endpoints, complex child/sibling dependencies and
  native-view acceptance remain unverified; no retail capture of the event, loop or
  render-wait cases, or of an animated server HUD or toast, has been made, and neither have
  matching Cinnabar captures. Each animated frame lays out incrementally:
  it measures and places the animated controls, their ancestors and what they move, and
  scrolling a settled form keeps its measurements. While a fitting scroll view hides its bar,
  a frame still places the whole form. The `grow_*` and `settled_scroll` cases of the
  `server_form_edits` benchmark have not been run, so performance acceptance remains open.
  Animated HUD ticks have no benchmark yet. Next are containers and other generic screens, once
  measured.
  Overlapping requests keep the active form and answer busy, including reused IDs.
  Answered button and custom forms retain their rendered surface for an explicitly provisional
  250 ms handoff grace: a replacement received in that window swaps in place, otherwise the
  surface expires while input edges stay consumed. Version-matched native timing and visual
  acceptance remain open.
  Busy cancellations retain every request through transport backpressure.
  Custom forms retain control locks and publish enabled bindings for the current
  game phase without removing locked response values; device acceptance remains open.
  Server settings retain drafts across tabs and submit their final values when
  settings close. Embedding their controls within the settings panel instead of a
  separate form remains incomplete.
  NPC dialogue actions expose command/URL labels and pointer hit targets through
  their JSON-UI collection. A dialogue without a scene name shows the NPC actor's
  synced name tag, `InteractText` and `Actions` instead of the packet's fields.
  That text is read once when the screen opens rather than following later actor
  data updates, and a dialogue for an unknown or non-NPC actor still opens instead
  of being ignored. Actor portraits, matched acceptance for larger action lists
  and touch/console behavior remain incomplete.
  JSON-UI image and label cyclers turn on their page buttons, page indicators follow the
  cycler they name, and tooltip triggers show the popup above them or the one below at the
  top of their area. None has a matched retail capture yet. An on-screen button's
  `global`-scope press reaches only cyclers; vanilla feeds it back to every control.
  A command block opens vanilla's JSON-UI editor from the server's `ContainerOpen`, loaded from
  its block and actor, and reports a `CommandBlockUpdate` when a changed screen closes. The
  minecart command block editor, command autocomplete (`IntellisenseHandler`), the paste
  button (Ctrl+V pastes), Ctrl+A selecting its text, the profanity filter on shown text, the
  unicode-to-ASCII command input map, moving focus to the box on maximize and the gamepad-only close-button layout
  remain incomplete. Ctrl+V into an engine edit box is bounded by that box's capacity; whether
  the native route from the clipboard to its edit box adds a lower limit was not read.
  URL images use the UI texture-file allowance; aggregate encoded-image cache bounds
  and remaining image admission and download-deadline parity remain incomplete.
  Data-driven UI (DDUI) data stores assemble the server's flat `<store>.<property>.<path>`
  variables into one tree per screen instance: a change defines a variable, an update needs
  that definition and a counter no older than the stored one, and a removal drops one defined
  variable. This model is provisional and incomplete: the variable naming, index spelling,
  stale-counter rule and removal scope are unverified against the 1.26.70 client, and a
  removal naming a prefix, such as a whole screen instance, is rejected. Script `CustomForm` and `MessageBox` screens draw as an
  OreUI panel over the world; one shows at a time, later requests answer `UserBusy`,
  server closes, death and the close button answer with vanilla's reasons, and controls
  write the paths and counters the server accepts. Panel geometry, Escape closing,
  message-box layout, images, gamepad and touch input, pack-defined DDUI screens and
  reloads remain incomplete; a matched native capture remains open.
  URL images use the UI texture-file allowance. The download cache evicts its oldest
  handed-off bodies beyond the aggregate byte budget while preserving display readiness;
  atlas misses fetch released bodies again. Unclaimed bodies remain until first handoff.
  UI-atlas residency and replacement invalidation remain follow-up work; image admission
  and download-deadline parity remain incomplete.
- [ ] `P5.7-PARITY-PERF` — Qualify combined chat, scoreboard, boss bars, inventory and
  forms at supported scales/aspects and devices, with bounded memory and stable frame work.
  Recipe-book projections validate each occupied ingredient source once across the catalog.
  Large recipe catalogs retain station entries across updates. Record and memory limits
  remain provisional pending comparison with matching Bedrock builds.
  A container screen's data change splices the controls it left unchanged from the last
  layout, so a drag-split step on the creative catalog places only the changed slots; a
  screen whose scroll content fits (bar panel suppressed) still lays out in full on each
  change, and hardware frame captures of drag splits remain open.
  Inventory preparation retains unchanged bindings and measurements across late display inputs.
  The first visible frame starts animations and defers scroll feedback to the following frame.
  Binding refreshes reuse paths and named sources while template identity and order stay fixed.
  Visibility-scheduled bindings follow the control's visibility under its ancestors, so a reopened
  panel takes current values. A retail comparison of reopened panels remains open.
  Unchanged bound output keeps its laid-out draw nodes. Draw updates retain replacement buffers,
  and immutable vertex arrays reuse storage only after every reader releases them.
  First-open and repeated-open hardware timing and combined-screen acceptance remain open.
- [ ] `P5.8-SETTINGS` — Close menu, control, video and persistence acceptance. Desktop
  wiring alone does not establish native parity; language-specific scale dialogs,
  safe-zone handling, service-controlled spacing and touch/console behavior remain open.
  Desktop fullscreen entry is journaled until the platform reports the window settled
  (AppKit's enter notification on macOS, the compositor's configure on Wayland) and a
  presentation extracted afterwards completes. An interrupted entry resets only fullscreen
  on the next launch; successful entry and orderly exits preserve the preference, and a
  client launched during another's entry waits for its lease. X11 reports the request
  before the window manager applies it, so its settle confirmation is incomplete; native
  compositor failure acceptance remains open.
  Storage lists downloaded server-pack icons, names, versions and IDs with search, individual
  deletion and a separate clear-all confirmation. Cache housekeeping files and imported
  packs are excluded. Missing display metadata falls back to the archive filename.
  A coalescing background worker scans inventories, metadata and icons; loading disables
  deletion and obsolete scan results cannot replace the latest requested inventory.
  Missing or unreadable icons use the pack placeholder; optional encoded-icon limits and
  image-decode budgets are presentation fallbacks, not pack admission limits. Localized names
  currently use the English pack fallback. Live Windows input and matched native storage
  acceptance remain incomplete.
  Video groups controls in six tabs and keeps scroll positions during the session.
  Appearance groups menu and cosmetic options. Settings search ranks translated labels,
  aliases, panel headings, offered choices and help text, with editable results, category
  jumps and input bindings.
  Registered options support saved favorites, a modified filter and individual resets.
  Desktop live input acceptance remains open.
  Social → Chat exposes the existing chat preferences, shared opacity, duration and
  position controls, and one reset for all displayed Chat settings. Chat uses the bundled
  Cinnangles Sans font without a typeface selector; font sizing applies directly and
  obsolete saved typeface values are ignored. Chat and mention colors apply to decoded
  message labels without changing server pack inputs. Mention tokens preserve surrounding
  formatting and completion name spellings. The target setting colors all names or only
  the current local display name and the all-player mention. Full live mention acceptance
  remains incomplete.
  Emote filtering and narration remain unavailable and store preferences only.
  Offline rendered fixtures cover the panel, values, palettes and reset confirmation;
  live input acceptance remains incomplete. Font size 5–20/default 10 and spacing
  0–100/default 0 remain provisional host ranges, without confirmed native defaults.
  Social → Discord now exposes the Rich Presence master switch plus persisted privacy,
  party-size, elapsed-time and join-request controls; each is applied to the Discord
  activity payload and the panel has its own reset. Live Discord desktop acceptance and
  native settings parity remain incomplete.

The inherited interaction acceptance scope also includes full item identity and use phases,
replacement/deferred releases, mounted inventory, sign filtering/length/structured text,
native emote admission/cancellation/timing, overlapping dimension/respawn loading screens,
and server-authored chat hover/input behavior. Respawn readiness retires the death route
and pending retries independently of a later health refresh, in UI packet order; a later
authoritative life-to-death transition opens a fresh route and withholds player input
until respawn readiness, even when no respawn-search packet arrives. Dimension changes
keep that hold and input ticks keep advancing. Regression coverage does not
close live server, loading-screen or other-device acceptance. Keep native input state
independent of custom emote playback and presentation-only changes.

Chat message Send controls resolve command text from an overlapping sibling editor.
Missing, disabled or ambiguous message editors cannot submit the main chat draft.
Live acceptance of name clicks, inventory opening, typing and history together remains open.

Ordered desktop interactions still need live input and overload-timing acceptance,
global camera-sampling qualification, other input modes and device-specific chords.
Block outlines, mining and placement share the block-centre pick trim.
Incomplete: exact 1.26.50 confirmation, the touch-option input remap and live
client/server reach captures.
The bounded burst/neutrality recovery policy remains provisional. Per-frame admission
regressions do not close the surrounding input, movement or interaction gates.
Selection-only hotbar changes coalesce into the next tick's equipment announcement.
Same-frame hand actions still announce their selection first; matching their complete
native packet order remains incomplete. A hotbar press behind pending work applies
locally when its frame ends, because the native digit handler has no such gate. A press
during an accepted item release still expires, which is a confirmed gap. A queued attack
press takes the newer slot; native's order for that case and its mouse-wheel path are
unverified.

### Held block placement

Held placement retains complete ordinary/liquid frame picks in arrival order and consumes
that buffer once before simulation. Repeats refresh bounded stored intercepts, preserve
eligible original-hit fallback, and may retry later observations while the unchanged
native deadline remains due. Locked-line support does not receive a second centre-distance
filter. Ordinary and liquid queries retain their availability independently. Refreshed
indirect support can become a direct top-face hit. Placement shares the same upcoming-tick
item category cooldowns with air use and starts them only after transport admission.
Like native, boat and raft use selects the liquid-aware ray, which hits source liquid and
passes through flowing liquid. Native uses the ordinary hit first and takes the liquid hit only
when that use fails, so a chest, door, charged respawn anchor or other block with a verified
local use wins for every liquid-targeting item, including on held repeats. Incomplete: other
uses that depend on the held item or block state, such as a cauldron or dry ground seen through
water by a boat, still go to the liquid.
Native also predicts a successful boat use.
Regression coverage includes buffered aims, bounded float segments, same-tick retries,
category expiry and actor lifetime/streaming boundaries. The focused app and domain
suites pass. A headless local-server bridge comparison reproduces the old fall and keeps
the fixed player supported; live native-client and wider placement acceptance remain open.
Direction/face/intercept retention, repeat timing and reset behavior across slot/item
changes, unavailable selection and deferred presses still need confirmation. Empty hands
and hoes or pickaxes send due crop attempts even when local use fails, allowing server-owned
harvesting. Other unpredicted item-specific uses remain suspended to preserve success timing. Bucket repeat eligibility and prediction of
item-specific uses on blocks remain incomplete. Preserve the explicit incomplete scope in the
[held-placement reference](docs/reference/held-block-placement.md).

See [inventory ownership](docs/architecture/inventory.md),
[launcher/UI ownership](docs/architecture/launcher-ui.md),
[OreUI](docs/oreui.md) and [desktop settings evidence](docs/evidence/desktop-video-settings.md).

## Phase 6 — Online product surface

Online services are implemented. Startup requires login facts and PlayerSpawn;
radius replies remain ordered play updates without holding startup. Complete
acceptance still covers authenticated
server/Realm/friend-world joins, transfers, reconnect/disconnect, account switching,
presence, invites and required-pack failures. Preserve transport/session identity
and keep actual account details out of captures and reports published with PRs.
If ICE fails to connect while a signed-in addressed join sets up NetherNet, before the
player has been asked to trust the server's identity, the join tries RakNet once at the
same address. Parity
and live acceptance of this recovery remain unverified.
Signed-in addressed NetherNet joins, and transfers from any signed-in target, gather ICE
candidates through the STUN URL of the account's Player Messaging relay config, as vanilla
does; signed-out joins gather local candidates only. The config is requested once per account
and reused until its expiry (a week), as vanilla holds it from sign-in. A refused relay request,
or one past the 10 s implementation bound, leaves the join on local candidates; that bound is
unverified. Realm, friend and raw NetherNet joins likewise keep only the STUN URLs of their
signaling's ICE servers. Confirmed gap: Cinnabar still drops the relay config's TURN URL and
never relays a join, although it now builds the `lunar-bedrock/turn/v6` fork (`lunar-v6`) that
follows 300 Try Alternate, unverified against live Xbox TURN allocation; vanilla can
relay when no direct path exists. NAT and relay-only join acceptance remain open.
NetherNet connections keep a 5 MiB SCTP receive window, the default libwebrtc's dcsctp
transport keeps, so one server message up to that size completes as it does in vanilla;
pion's 1 MiB default stalled such a message with the association open. The value comes from
libwebrtc source and BDS's dcsctp build; the client binary's window is unverified.
NetherNet host-candidate gathering uses go-nethernet's setting engine, which applies the
interface and address filters read from the 26.30 client's libwebrtc network manager and asks
each STUN server from one socket per address family, so a single local address that cannot reach
the server no longer holds the offer; a family that resolves the server but cannot reach it still
holds the offer for pion's 5 s STUN timeout. Lifeboat ignored connectivity checks from a host whose offer also listed many stopped
bridges. Confirmed gaps: deprecated IPv6 addresses are
still gathered; and vanilla's cap on IPv6 networks per session is not applied because its
configured value is unverified. A version-matched comparison against the host candidates a retail
client offers is unverified, as are the Windows client's adapter rule and vanilla's
server-reflexive gathering and offer timing.
Leaving closes old ingress immediately and releases buffered session payloads off the
menu frame. Uploaded panorama faces remain ready during gameplay while their CPU pixels
are released. `CINNABAR_LEAVE` records menu GPU completion separately from background
retirement. Regression coverage fences immediate reconnect attempts; displayed-frame and
reference-hardware leave latency remain unqualified.
Core transfer/disconnect terminals can abandon unfinished join preparation; ordinary
preparation and presentation readiness remain required for a successful join. Live
server latency impact and the complete transfer acceptance matrix remain unqualified.

Realm membership: invitation codes are verified, then accepted only after confirmation.
Realms owned by another XUID list as joined, offer Leave Realm with vanilla's
`playscreen.confirmLeave*` confirmation, and are removed once `DELETE /invites/<id>` succeeds.
The leave endpoint follows community references (MinecraftAuth, wiki.vg), not a native capture.
Incomplete: live remote acceptance and leave, pending-invitation acceptance, subscription creation,
multiplayer permission admission, service-specific errors, the native confirm popup's button
labels, and OreUI placement parity for Leave. This does not close the Realm management parity gate.

Server pack acquisition, handoff and stack composition no longer impose fixed archive-count
or compressed-byte quotas. Saved server lists retain every imported entry. Declared sizes,
identity, digests and framing remain validated. Experience selections preserve service errors
and wait for the account core result. Featured joins use the resolved server address in the login
claim. On protocol 2259, a signed-in headless client joined Lifeboat through its featured
catalog target, completed pack negotiation, received StartGame and rendered its first world
frame after the loading screen cleared. Retail packet bodies and timing remain unverified.
Complete featured-server acceptance remains open:
large-pack preparation can be slow or fail, and sparse startup terrain can leave loading open.
Server language loading retains every readable English and selected-locale layer without fixed
table, entry or process quotas, and folds inserted keys to ASCII lowercase. Unreadable sources
and allocation failures are diagnosed without discarding other definitions. Complete pack-content
acceptance remains open. Local imports, decompression, UI/text expansion and other admission limits
or compressed-byte quotas. Safe member paths have no added byte cutoff; server manifests
and default member reads retain complete declared content. Manifest subpack lists have no separate
row-count cutoff; server and local loading share the existing field validation and device-tier
selection. Native runtime and device acceptance for larger subpack lists remain open.
Explicit subscriber limits and large-content live and performance acceptance remain open.
Saved server lists retain every
imported entry. Declared sizes, identity, digests and framing remain validated. Experience
selections preserve service errors and wait for the account core result. Complete
featured-server, menu and gameplay qualification remains open, including large-pack
preparation and broader sparse-startup coverage.
Server handoff keeps the advertised UUID and version for stack selection when a valid
archive's manifest names another identity; local imports and library selections still match
exactly, preserving numeric array versions through import and installed-pack admission.
Pack version components use the supported 16-bit range; format-version arrays narrow their
components before parser selection, and versions below the first parser slice are rejected.
The matching Gophertunnel transfer change and broader live acceptance remain incomplete.
Local imports, decompression, UI/text expansion, language memory and other admission limits
still need version-matched verification; the limit inventory closes no whole-client parity gate.
Pack JSON whose value tree could need more than 1 GiB is refused before parsing, so a
small archive cannot inflate into an allocation abort; that memory bound is an unverified limit.
Pack JSON preserves raw control characters inside strings, including multiline manifest
descriptions, through the shared parser used by local import and installed-pack admission.
Global pack import also accepts Java Edition resource packs: an archive or folder with
`pack.mcmeta` and no Bedrock manifest is translated by `java-resource-pack` into an ordinary
Bedrock pack, which then passes the usual import validation. This is a Cinnabar feature without
a vanilla counterpart. Translation covers block and item textures for pre-1.13 layouts (1.7
and 1.8 included) and flattened layouts, worn armour including 1.21.2+ equipment, pre-coloured
potions, clock and compass atlases from frames or pre-1.9 strips, the legacy HUD atlases and
1.20.2+ HUD sprites, and OptiFine overworld skies. Targets vanilla ships as TGA are written as TGA
so vanilla's `.tga` cannot shadow them, and grass sides are composed into Bedrock's tint masks.
Every vanilla 1.7.10 and 1.8.9 block and item texture with a Bedrock counterpart maps to it, and
their HUD crops match pixel for pixel. Translation holds at most 1 GiB of decoded and derived
pixels, an implementation bound rather than a vanilla limit.
Compasses and clocks animate with a pack's own strips: its `compass_atlas`, `recovery_compass_atlas`
and `watch_atlas` images, shown at the native 32 and 64 frames. A strip under the Java item name
(`compass.png`, `clock.png`) in a Bedrock pack at exactly the native frame count is also used.
That Java-named route is a provisional approximation with no vanilla counterpart, so it closes no
parity gate; a partial strip is ignored rather than mixed with base frames. The
Java-to-Bedrock name tables and potion tints were derived outside the repository by matching
Java Edition client textures against bedrock-samples; a fixture-gated test checks every table
target and the flipbook list against the pinned sample pack, but no pinned Java source checks the
Java side. Incomplete: dye-masked TGA targets (leather armour and items, firework charges), whose alpha
encoding has no Java equivalent, Java animation metadata, models, block states, fonts, sounds, languages,
entity and GUI textures beyond armour and the HUD, and OptiFine features other than the
overworld sky are ignored. Import from Java launcher folders and live rendering acceptance with
real Java packs remain open.

Cosmetics require live authenticated multi-account acceptance, catalog/motion envelope
coverage, supported slot/ownership enforcement, player-preview acceptance and hardware
qualification. Payments and moderation remain incomplete; rollout must respect API/client
compatibility. Existing catalog content is owned by the API repository.

## Phase 7 — Local worlds

All player local worlds use BDS, including Infinite and Flat terrain. Creation and import
refuse unsupported runtimes; there is no bundled Dragonfly fallback. Existing Dragonfly saves
remain listed, with an explicit conversion-required error before opening and no
automatic file changes. Desktop folder access allows manual backups; Android export and
conversion remain unavailable. The checkout-only server, `cinnabarext`, Dragonfly extension example,
Experience runtime and `cinnabar-cxb` remain developer tools. Qualify creation, offline play,
reload, import, persistence and hosting/session teardown across supported platforms; the accepted
local-world scope does not establish full vanilla world-generation parity.
Create and edit forms persist BDS advanced, multiplayer and cheat options through a shared
catalog and generated server properties and level data. Settings' in-game Game section saves
changes and sends supported live changes through the BDS console. Metadata save failures restore
confirmed values and show a retry message in Game; failed console writes show a next-start notice.
Save replies refresh all confirmed settings and retain newer pending selections. World toggles keep
keyboard and gamepad focus across value changes. A successful save clears superseded errors for its
settings, while unrelated save failures remain visible. Live edits remain pending until a successful
server exit. Changing the default game mode also sends a targeted console command for the connected
host; the world default and default player permission still take effect on the next start. Console
write success does not confirm the server applied the player mode; live acceptance and native
settings parity remain incomplete. Pack and experiment
configuration, hardcore, flat presets, Education Edition, operator status for a signed-out or
offline-fallback host, the in-game Personal Game Mode and Multiplayer section, and live acceptance
of every option on supported platforms remain incomplete.
Join initiation failures log their full cause for local worlds and direct sessions as well as
launcher server joins. The offline Android join report still lacks a reproduced failure or session
log; logging the cause improves diagnosis and does not close its acceptance gap.
The Android translated runtime supplies a loopback route and passes two consecutive offline
transport, signed-out login and spawn checks in an ordinary Android 15 emulator app sandbox.
Signed-in local HTTP joins retry once with local identity when account services fail before transport
or the launcher's own server reports missing verification keys; other rejections and external or
transferred servers retain their authentication policy. Player-data continuity between account-backed
and local identities, offline acceptance in the full APK and physical-phone retesting remain open. Other BDS hosts can still
offer no NetherNet route with every external interface down, producing an explanatory error.
Local HTTP and LAN joins include client loopback ICE candidates. Full offline play of native
BDS worlds is still a confirmed gap: without a non-loopback network interface BDS
offers no NetherNet route, so the join fails with an explanation instead of connecting.
Startup logs report milestone elapsed times and child-process CPU time when available.
Native and translated BDS startup overlaps host-profile loading and confirms any changed
operator grant before reporting running; container servers still resolve it before launch.
Saved BDS worlds start only on an explicit open. Leaving requests a save and stop immediately;
reopening waits for the previous server's save and cleanup. Android setup still prepares reusable
startup code in an isolated temporary world. Full APK and physical-phone lifecycle acceptance,
battery cost, startup profiling and the ten-second join target remain open.

See [local worlds](docs/local-worlds.md).

## Phase 8 — Audio, polish and packaging

Qualify audio admission, spatial playback, music and lifecycle behavior on supported
platforms. Missing source music/ambience requires lawful local input or the documented
fallback; do not bundle game assets to fill gaps.
Native audio follows changes to the system default output on its owner thread, retaining
active and queued sounds across output replacement and retrying unavailable devices.
Failed output streams also reopen on the same endpoint, with repeated callback errors
coalesced per transport. [Output recovery](docs/reference/audio-output-recovery.md)
preserves the mixer; the contributor reproduced the ALSA failure and confirmed
recovery on the affected machine. The initial backend failure cause remains unknown.
The first failure of each outage is logged as a warning, and an outage that outlasts a
handoff raises one in-game toast with the platform's likeliest fix; the log links the
[sound troubleshooting guide](docs/audio-troubleshooting.md). Unit tests cover the outage
threshold and toast; the three-second threshold is provisional, and live acceptance with a
real unavailable output and the guide's per-distribution steps remain incomplete.
The sound-definition catalog matches the current sample-pack pin; compiler coverage
checks a UI sound and guards the manifest associated with the sound-definition digest.
JSON-UI and container controls play their declared press sounds, and OreUI controls play the theme
click with vanilla's press timing. Confirmed gaps in OreUI interface sound: the drawer open and close
sounds, hardcore toggle sounds and the uneventful-navigation reject. A gamepad button aliased to a
control and a held touch's release are unverified, so they may click differently from vanilla, and
touch on a server list section sounds at once instead of after the resting delay. Audible capture of
these clicks remains open.
Automated transport tests cover switching and recovery. The polling cadence is provisional;
native switch timing and live Bluetooth/platform acceptance remain incomplete.
World sounds use the native distance curves: inverse from one block by default, linear
with only a maximum, inverse from the definition's minimum otherwise, and start within
16 blocks scaled by loud volumes. Whether jukebox records pass that start gate is unverified.
Overlapping sound starts keep independent playback cursors and pitches while sharing
decoded samples, including cold starts. The unverified six-voice per-definition cap
is removed; [overall audio admission budgets](docs/reference/audio-polyphony.md),
native voice stealing and matched server-melody listening remain incomplete.
Startup sound prewarming prioritizes routed attack and player-hurt samples, including
their finite alternatives within the prewarm byte budget. Comparative combat sound
latency, server-pack prewarming and physical output latency remain incomplete.
Actor attacks voice the player's no-damage, critical or strong attack sound on the frame
they are sent, and the local server sends that sound only to other players. Damage
prediction counts the held item and its enchantments as zero, so Weakness II or stronger
with a weapon is incomplete. Custom `minecraft:swing_sounds` overrides and critical hits
on non-mob ordinary actors such as leash knots remain incomplete.

Block sound materials resolve from pack entries, then base server components, then a
stone fallback. Explicitly empty pack materials disable block sound lookup.
Block and interactive events a material lacks fall back to the `normal`
material's event, then its default, as the native lookup does. Per-permutation sound
components and native qualification of the unnamed-block stone fallback remain incomplete.

Complete clean-install, first-run asset preparation, update/install recovery, startup
and crash diagnostics, packaging and platform acceptance. Required carriers must pass
validation; retain only the explicitly permitted diagnostic/optional fallbacks.
Non-authoritative camera movement requires developer-control or acceptance support.
Packaging builds reject `--freecam` and `--auto-fly` and omit their movement system.
First-run setup retains extracted resource versions, bound to their pinned archive hashes,
so compiler updates reuse source packs while rebuilding stale carriers. Packaged upgrade and
rollback acceptance of this reuse remains incomplete.
On macOS and extracted Linux AppDirs, a staged update's carriers build in the background at
the lowest priority with bounded parallelism, and its first launch promotes them without
setup. Windows MSI updates still prepare at launch. Packaged update acceptance and frame-time
captures of a game running beside the background build remain incomplete.
Packaged launches pass an ownership gate before first-run setup, downloads, worlds or joins.
Proof sources plug in per platform and any one passes: a store install, best-effort and checked
every launch, and a Microsoft account signed in through Cinnabar's own app when
`CINNABAR_MSA_CLIENT_ID` is built in. On Windows the store install is Minecraft for Windows
registered for the user (Windows package API). AtlasOS can strip Gaming Services, without
which the Store cannot install the game; with both missing it drops that source, so it stays
ungated until the account source exists. Its marker is a registry value anyone can set. On Android the store
install is `com.mojang.minecraftpe`, never the trial, signed by Mojang's certificate and
installed by Google Play, itself signed by Google,
not by `adb` (`PackageManager` metadata only; before API 30 an `adb` install naming Play as its
installer passes, and a Play install carried over from Android 10 records no initiator, so it
fails until Play updates or reinstalls it). Amazon Appstore copies are re-signed with a key
Amazon does not publish, so they cannot pass until that signer is pinned. Android's setup
activity draws the gate's screens before setup downloads, local worlds and joins, and the game
activity checks the install again. Android offers no account source yet: its game activity,
restored after the process ends, starts without the setup activity and cannot ask for a sign-in.
The Android store source is dropped only where one probe cleanly finds Google Play absent for
the user, disabled or not signed by Google: such devices have no proof source, so they stay
ungated until an Android account source exists. A probe that cannot read Play keeps the gate on
and refuses as unverifiable whatever it found of the game, and Try again probes again. The
account check keeps a 30-day pass, re-checks in the background, survives outages with a prior
pass and revokes only after two not-owned answers a day apart; the account manager lists that
account and warns before removing it. The gate is on where a source exists: Windows, and Android
devices with a usable Play, now; macOS and Linux once the client ID is set, which waits on
Mojang approving Cinnabar's app; iOS needs an in-game gate, since its setup runs no first-run
window. No release has qualified the account path against real accounts (owned, Game Pass,
Java-only, child, non-owner), the Windows source against a current Store or Xbox app install, or
the Android source on Play and sideloaded devices across API 26–35, with the setup screens at
large font scales.
Bootstrap windows initialize only the platform-preferred graphics API by default, preserving explicit `WGPU_BACKEND` overrides, so unused Windows Vulkan drivers are not loaded before setup can fall back to system dialogs. Affected Intel driver and dual-GPU acceptance remain incomplete.
Android Auto tries Vulkan before GLES 3.2 with texture views. Installation no longer requires
Vulkan. Startup, resume and terrain rendering on physical Android devices remain unverified.
GLES shaders now keep position invariance on the vertex output only. On a Xiaomi Pad 6,
recheck that the depth-writing liquid pipeline compiles at startup and water renders in a world.
Android Adreno GLES contexts skip robust buffer access, whose out-of-bounds pass raised an Adreno
link assertion on the depth-writing liquid pipeline; liquid corner lookups also avoid dynamically
indexed constant arrays. The wgpu GLES backend emits no shader bounds checks, so on Adreno GLES an
out-of-range buffer index in vertex pulling or a shader pack is undefined behavior rather than a
robust read. Verify GLES startup and water and lava rendering on the device that reported it.
Remaining gaps: closing the app during its first load can keep Auto on GLES until the next update,
and the EGL backend can panic after a failed swap or when another thread holds its context past 6 s.
Opt-in Windows OpenGL remains unverified on hardware, both presentation and in-world rendering. [Linux OpenGL](https://github.com/cinnabar-mc/cinnabar/issues/3345) needs window surface recovery.
Particle atlas updates scope dynamic tile staging as well as base allocation. A failed tile update drops its partial atlas, keeps the generation uncommitted and retries the base plus current patches after retirement. Repeated failures keep exponential backoff until both the base and tiles upload successfully. Low-memory desktop GPU acceptance remains incomplete.

Menu launches validate required startup artwork before entering the event loop. Static interface preparation overlaps renderer setup. World CPU assets prepare after the first completed menu frame, while GPU owners and world pipelines prepare on workers during the idle menu. Vulkan persists its driver pipeline cache and DX12 its compiled shader bytecode. Before joins are admitted, the retained local appearance and pending catalog results adopt the validated default skin when no player or catalog image was selected. Native launch latency and the first ten frames' hitch budgets still need hardware acceptance.
Desktop startup feedback starts without waiting for its loading window, which stays hidden when the first menu frame arrives before its show delay, and uses the menus' stepped GUI scale and saved offset. Android has an asset-independent starting theme and activity overlay. Android first-run consent, download and preparation progress and failure retry draw on that startup screen; an emulator fixture with scripted setup reports confirms the flow, and a clean-install run with real downloads on a phone remains pending. Feedback retires after a completed destination-interface frame. Desktop and Android-emulator recordings confirm feedback and handoff to the first menu with prepared assets. The game activity's UI thread waits on the game thread until its event loop starts, and Android reports the app as not responding after 5 s; the setup activity therefore loads the startup carriers before starting the game activity. Interface and renderer preparation and the first frame still run inside that wait, so moving them out of it, low-end-phone acceptance and broader device acceptance remain pending. Known setup issue: a setup activity waiting on the player at the consent or ownership prompt holds the process-wide setup lock, so a second setup activity opened in another task stays on its startup screen until the first is closed.

The setup and crash windows use Apple's Game Controller framework on macOS for controller
buttons and hotplugging, including controllers unavailable through HID compatibility.
HID-only controllers retain their existing backend, with duplicate native delivery suppressed.
Gameplay enables Bevy's controller device plugin. Physical Xbox controller acceptance on
macOS, including gameplay input, remains incomplete.

Android controller key and joystick events reach Bevy as gamepads through the pinned winit
fork, with hotplug scans naming devices. Physical keyboards use winit's existing key path.
The winit fork delivers mice as cursor, button, wheel and relative-motion input instead of
touches and finishes those events as handled, so Android never dispatches them to the
activity's own mouse forwarding;
the hybrid input path described below reads mouse activity from the window event stream for
mode arbitration. Gameplay asks the activity for pointer capture from both the mobile input
plugin and the hybrid path, which remain to be merged into one requester along with removing
the unreachable activity mouse forwarding. Device acceptance with Bluetooth and USB mice and
keyboards, and Xbox, PlayStation and generic controllers remains incomplete, as do
controllers whose right stick uses `AXIS_RX`/`AXIS_RY`.
iOS reads physical keys, mouse motion, buttons and scrolling, and extended-profile controllers
through the Game Controller framework. Keyboard and mouse callbacks reach both Bevy's typed
messages and ordered window stream, including unlocked primary clicks for binding capture and
data-driven forms. A UIKit recognizer consumes mouse-generated touches before winit sees them,
while finger and Pencil touches retain their own path. UIKit hover and click gestures update
the unlocked menu pointer in window coordinates without requesting a native cursor warp.
Gameplay locks the iPadOS pointer through the winit fork
so mouse clicks do not also arrive as touches. While text input is enabled, the keyboard's
Backspace yields to winit's text path. Device acceptance remains incomplete, including mouse
delta and scroll directions and scales, pointer-touch deduplication, Enter handling in focused
text fields, and micro-profile controllers.

Linux crash capture tolerates unreadable thread stacks and preserves available registers
and other threads' stacks.

Linux updates support writable AppImages and extracted AppDirs, including `install.sh`
installations, with verified extraction and startup rollback. Packaged Linux update and
rollback acceptance on a desktop remains incomplete.
Updates settings keep channel selection, fresh checks, measured download progress and
restart actions together. Explicit older-channel switches retain signature and hash checks,
require a restart action and bind consent to the installed version and build.
Packaged channel-switch and downgrade acceptance on macOS, Linux and Windows remains incomplete.
Launching a retained Linux manual download can offer installation into the existing
script-managed AppDir, after revalidating its signed manifest and image. End-to-end
desktop acceptance of this recovery path remains incomplete.

Windows runtime executables use `asInvoker` manifests and allow both normal and elevated
launches. Confirmed renderer device loss persists the failed API for the next launch's
existing fallback policy, including failures after the first completed frame. Memory exhaustion
and ordinary exits do not exclude an API; settings changes and exhausted-candidate retries
retain their existing recovery behavior. Native Windows startup, update and crash-restart
acceptance, including device-loss recovery on affected hardware, remains incomplete.

Raspberry Pi Linux packaging includes a native ARM64 AppImage. Terrain and actor
fragment interfaces fit the fifteen inter-stage variables V3DV exposes, including
front-facing. Clean-install and displayed-frame acceptance across supported Pi
models remain incomplete.

Linux x86-64 Flatpak packaging prepares locked offline sources and delegates application
updates to Flatpak only in its own sandbox. Clean-install, login, rendering, local-world,
import, Discord integration and update acceptance inside the sandbox, and a stable-release
Flathub submission remain incomplete.

## Experimental hosts and extensions

- Browser/Android implementation and CI checks do not close their complete join, pack,
  transfer/reconnect, input/UI, audio, memory or hardware-performance acceptance matrices.
  GPU validation and internal errors retain their driver description for the terminal report and
  log the full error source before stopping. Injected handler regressions cover all four GPU error
  categories; these diagnostics do not establish the cause of Android device-loss reports.
  Android exit reports retain the beginning and end of long logs so startup build and adapter
  context survives a busy session. On Android 15 and newer, native tombstones can identify the
  calling thread, pipeline and shader variants active during Vulkan graphics pipeline creation.
  Capture on an affected Adreno 730 remains unverified. Qualcomm compiler startup faults still
  lack a reduced failing shader and affected-device acceptance.
  Built-in shaders avoid forwarding matrix parameters between functions to prevent an Adreno
  Vulkan compiler crash. Startup is confirmed on an affected Adreno 660 device; broader Android
  rendering acceptance remains incomplete. Carrier texture pages hold at most 1,024 layers to fit
  Mali's array limit. Server block overlays reserve every base carrier page before allocating
  device-bounded shards; world textures, fallback faces and carried items share page/layer addresses.
  Mali and PowerVR adapters cull terrain on the CPU without compiling the cull kernels.
  The compute cull lost the device on a tested Mali phone, and a Galaxy A04 / PowerVR GE8320
  tombstone shows two threads compiling pipelines while one aborts in the driver compiler.
  Mali, PowerVR Rogue and PowerVR BXM-8-256 Vulkan devices now serialize shader-module and
  pipeline creation through one device lock. PowerVR phone confirmation remains open.
  Later Mali-G57 tombstones fault the same way with only one thread compiling. Arm's
  r51p0 offline compiler faults on the model and transparent terrain vertex programs because
  bool struct members merge across returns. Those flags are now `u32`, and a test keeps
  terrain structs free of bools. Mali phones have not confirmed the fix, so these vendor
  workarounds and target-device visual acceptance stay incomplete.
  Qualcomm's proprietary Adreno driver (not Mesa Turnip) also takes the device lock: Snapdragon
  tombstones from v0.1.29 to v0.1.31 show two pipeline-creation threads in its compiler, in half of
  them both faulting at the same instruction, with the failing program changing between launches. No
  Adreno phone has confirmed that serializing avoids the crash; if it persists, the single
  compiling thread identifies the failing program. On these drivers the lock also covers
  shader-module destruction, including each pipeline's temporary stage modules, and
  pipeline-cache creation, reads and destruction. Builds with the lock still stop on Adreno 619,
  735 and 740 (drivers dated July to November 2025) a few hundred milliseconds after the first
  menu frame. Pipeline creation on a compile worker returns an unexpected `VkResult`, which
  wgpu reports as a lost device. Since late October, Vulkan 1.2+ devices received SPIR-V 1.5+,
  whose struct copies use `OpCopyLogical`; Dawn and ANGLE keep that instruction away from
  Qualcomm's proprietary compiler. Qualcomm's and Arm's proprietary drivers now get SPIR-V 1.3 without it. No affected
  phone has confirmed the change, so Adreno startup acceptance stays incomplete.
  Terrain has a four-storage-buffer layout for constrained devices, with CPU culling and shared actor and hand bone endpoints. Unsupported graphics devices return a
  startup error through the desktop dialog or Android activity. Shader packs report a load error and
  keep native rendering when their helper kernels exceed the device's per-stage storage budget.
  The compact table still needs paging when its combined sources exceed one storage binding.
  Headless native-GPU fixtures compare completed terrain coverage across direct and indirect
  draws and both storage layouts, including occlusion toggles and removal/reupload controls.
  Native Android fixtures also capture completed frames through ADB, using the adapter's limits
  while constraining the storage budget. Proprietary Adreno Vulkan drivers use direct terrain
  draws after indirect draws produced empty frames on Adreno 619 and 750. Both devices pass the
  coverage, occlusion and reupload fixtures with this fallback; PowerVR GE8320 also passes.
  On an Adreno 650 phone the batched unit path draws 20% more frames than the per-section
  fallback once its solid and cutout sections draw nearest first (26.0 against 21.6 fps, and
  38.3 against 45.4 ms median GPU frame), so disabling batching there is a regression; both
  paths still trail vanilla's 113 fps. Sampling the frame's passes puts solid terrain at
  15.1 ms of a 25.0 ms GPU frame at full resolution, about 13 ms of it pixel-dependent, and
  half resolution still measures 52.7 fps against vanilla's 113.1, so parity needs a cheaper
  terrain shading path and cheaper fixed passes rather than another submission change. Which
  shader feature dominates is unverified
  ([evidence](docs/evidence/android-terrain-draw-path.md)).
  Mali-G57, Mali-G78, Mali-G715 and PowerVR DXT fixture pipeline compilation failed before
  completed frames. Shader translation now separates logical Function/Private allocations from
  host buffer layouts and preserves either advertised image-robustness feature. Composed terrain
  programs validate for Vulkan 1.1 and 1.3 with bounds checks enabled, and host terrain pixels
  remain unchanged; physical-device validation of these compiler fixes remains open.
  Intel DX12 drivers older than the `24.x` branch also use direct terrain draws: HD Graphics 520
  with driver `23.20.16.4905` faulted in counted GPU-cull draws and drew no opaque terrain with
  CPU-culled indirect draws. The version bound is from one report. The same drivers compile with
  FXC: that adapter lost the device building an indirect-validation pipeline with DXC and fell back
  to the software adapter. A player reported a stable launch with `WGPU_DX12_COMPILER=fxc`, and
  their later v0.1.31 recording shows direct terrain drawing on that adapter with occlusion culling
  on. No log confirms the compiler of that run, automatic FXC selection has not run on that
  hardware, and its terrain stays far over the frame budget.
  Auto now avoids DX12 on every Intel driver below `31.0.101.3430`, the bound the 1.26.71.1 Windows
  client applies. Unlike that client, Auto ignores versions it cannot read and ranks a flagged driver
  behind other hardware but ahead of WARP instead of rejecting it. Drivers from `31.0.101.2115` move
  to Vulkan, or stay on DX12 when Vulkan is missing or excluded after a crash; older integrated ones
  also match the Intel Vulkan rule and stay on DX12. Auto also avoids Vulkan on NVIDIA drivers below
  430, a provisional bound with no vanilla counterpart identified, but still uses it when DX12 is
  excluded. The startup log and performance report name each adapter skipped or used as a last
  resort. Neither rule has run on affected hardware.
  Devices on WARP, the DX12 software adapter, also compile with FXC: two Windows 10 players
  (WARP `10.0.19041.5794`, DXC) crashed in `d3d10warp.dll` on the pipeline compile workers
  after a few seconds in the menus, while Windows CI runs its GPU tests on WARP with FXC. The FXC
  rebuild has not run on those machines. GPUs without DX12 or Vulkan drivers, such as Intel HD
  Graphics 4000 on Windows, still have only WARP, which is far over the frame budget; a
  hardware path for them would need a backend the renderer does not have.
  Full-app terrain streaming, shader-pack compatibility and fallback performance acceptance
  remain incomplete across physical devices.
  Android packages a translator and pinned, cached guest runtime for BDS, the only
  player-facing local-world host. An Android-adapted GNU runtime starts BDS, creates
  and saves a world, shuts down cleanly and reopens it in a target-SDK-35 test app on an
  Android 15 VM with SELinux enforcing.
  Production protocol login and spawn also pass with an extended diagnostic deadline, including
  two consecutive runs with all external interfaces down. Translation requests stronger x86
  memory ordering, adds a loopback route and uses Android's resolver for host names. Earlier
  startup aborts leave reliability acceptance open. Full APK, physical-device, offline lifecycle,
  performance and 4/16 KB compatibility acceptance remain incomplete.
  Legacy and reverse name lookups still use the native resolver; only `getaddrinfo` uses Android's resolver.
  Setup refreshes a private export of Android's default accepted certificate authorities and supplies it
  to the translated server's TLS stack. An emulator check confirms the server reads the bundle;
  its effect on service authentication and startup time needs acceptance;
  the ten-second startup and join target is unverified.
  The guest library is downloaded directly and hash-checked, with valid cached copies reused;
  the source archive is needed only by the build toolchain.
  Translated code is cached for the matching server and packaged runtime, with later starts
  loading it without rewriting it at each stop.
  Android asset setup downloads the server and prepares reusable startup code in an isolated
  temporary world. Low memory defers code generation without consuming a producer attempt.
  Worlds reuse prepared code until the server or runtime changes. Missing game
  assets and cancellation still block client startup. Local-world preparation failures are logged
  and allow the client to start for remote play; BDS opens can run uncached without
  another scratch preparation. Producing startup code needs twice the cache budget free; cache writes are
  skipped before creating a file if they would exceed that budget or leave less free space than
  it. Physical-phone timing, shutdown, storage
  and executable-cache acceptance remain incomplete.
  Pipeline loading prepares single-sample coverage before switching to Performance.
  An Anti-Aliasing change keeps the world camera at its old sample count until every warm-up
  and actor variant for the new count and rendering configuration has compiled in the background.
  The new count's pipelines are requested only after it stays selected for a short settle time, so dragging
  the slider across stops does not queue compiles for the counts it passes.
  Readiness follows the current views and request, so cancelled sample counts cannot hold it;
  an acknowledgement from another HDR or rendering mode cannot authorize a switch. Pipelines
  outside warm-up still compile on first use, and hardware timing of the switch is unmeasured.
  The in-world Balanced-to-Performance transition retains the scene and settings in an Android VM capture; physical-device and startup-cost qualification remain incomplete.
  Android and iOS start with one coverage sample, as Bedrock does on its Mobile platform type, and
  read physical memory so the render-distance levels and resource-pack memory tiers use the
  device's RAM. Android raises the main, render and frame-worker threads, starts threads they spawn
  at normal priority and lowers lighting workers. Android 11 and later are asked to run the
  display at its highest rate for the current resolution, or at a lower frame-rate limit the
  player set; the system can still choose a lower rate. The frame pacer sleeps to its deadlines on
  Android and iOS instead of spinning. Displayed cadence, temperatures and clocks at 90 to 144 Hz
  are unmeasured on phones. On Mobile, Bedrock halves the rendered distance
  while the top screen shows a menu; that is not implemented because terrain drawing does not yet
  stop at the rendered distance, so only fog would move. Bedrock's dynamic resolution is
  unverified outside Vibrant Visuals. Physical-phone performance acceptance remains incomplete.
  Android restores immersive system bars on resume, window focus and keyboard dismissal,
  while preserving keyboard control. Native UI receives display-cutout insets combined with
  keyboard overlap at the window's DPI, while the world surface stays full size.
  The crosshair uses that full viewport while edge controls stay inside the safe area.
  Device-window regression coverage does not close
  physical-phone navigation, cutout or gameplay acceptance.
  Android pack, mod, skin and cape imports open the system document picker and copy the
  chosen documents into app cache storage before importing them, then release each copy after
  import or rejection. Mod update downloads stage in app-owned storage. Only the official mod's revision-aware
  declaration selects compatible releases through the API using the native build's
  full stamped commit and supported mod API revisions. New capabilities append a revision
  while retaining older supported revisions; unsupported APIs and catalogue failures
  do not fall back to latest;
  bounded digest-checked downloads retain registration, settings and grants; newly requested
  permissions stay off and are flagged on the card for explicit approval. Live published
  catalogue and reload acceptance remain open. Mod installation uses a
  no-overwrite rename instead of a hard link, which Android forbids; device acceptance and skin
  chosen documents into app cache storage before importing them. Mod installation and resource-pack
  cache publication use a no-overwrite rename instead of hard links; device acceptance and skin
  imports that need a sibling geometry file remain open.
  Keep browser gesture activation and background work within the host's event-loop rules.
  Touch-capable hosts expose persisted look sensitivity and control guidance. A utility dropdown, chat and pause share a centered row, with the dropdown on its own original icon rather than pause's; the dropdown toggles Debug Overlay and Player List and opens Emotes; inventory access follows the HUD hotbar. With that button the built-in HUD's status rows and bars span the hotbar's full width, as `centered_gui_elements_at_bottom_middle_touch` does in the pinned vanilla pack; a matched native touch frame remains outstanding. The joystick-and-crosshair layout uses proportional movement/action centers and height-based sizes. A Control mode option offers Bedrock's three modes, saved per install and defaulting to tap to interact: joystick or the classic D-pad (default centre and height share, forward diagonals while moving forward, centre jump) for movement, and world taps and holds (0.25 s tap window, 0.4 s hold, 0.05 screen-width turn threshold) or crosshair attack and use buttons for interaction. Unverified and provisional: which action each gesture performs on each target, crosshair visibility per mode, the turn threshold's sensitivity factor, D-pad axis values and diagonal rule, down diagonals, and sneak and sprint in the classic layout. Confirmed gap: the classic D-pad covers the start of bottom-left chat lines. Touchscreen settings offers a touch-control layout draft with dragging, corner resizing (0.5–3× uniform scale), alignment guides, snapping, grid, touch-accessible Undo/Redo, Save, Cancel and Reset; saved positions and sizes drive both artwork and hit regions. Control resizing is a Cinnabar layout-editor feature with no verified Bedrock size range. Mods with the controls grant add up to four labelled buttons each (sixteen shown) in the dropdown's button style; taps complete on release inside the button, reach only the owning mod's next frame, and placements persist by button id in the same editor. The sensitivity curve, movement/action parity, remapping, cutout handling and physical-device layout acceptance remain open.
  Touch-capable hosts expose persisted look sensitivity and control guidance. A utility dropdown, chat and pause share a centered row, with the dropdown on its own original icon rather than pause's; the dropdown toggles Debug Overlay and Player List and opens Emotes; inventory access follows the HUD hotbar. The touch Use button admits block placement and held repeats through the shared block-use handler. An action-button drag can turn the camera while the button stays held. The action-button threshold and matched-device interaction and packet comparison remain unverified. The sensitivity curve, movement/action layouts, remapping, customization, cutout handling and device layout acceptance remain open.
  Controller look follows vanilla's stick turn rate and sensitivity curve at full deflection. The stick dead zone and
  partial-deflection response, a side-by-side comparison with the vanilla client and physical controller acceptance remain open.
  Menu scroll regions and chat history accept captured finger drags; swipes cancel pending taps, and form slider gestures retain their own control. Native gesture calibration and full route/device acceptance remain open.
  Menu text editors request platform keyboards again on field changes and retaps. On mobile, the active screen requests the platform keyboard for its focused text editor, including inventory search, anvil and book text, signs, command blocks, server forms and mod fields. Inventory field retaps reopen the keyboard and tapping outside dismisses it. Android keyboard overlap reduces the UI layout viewport and reveals unchanged menu focus after resize. The People drawer filters the current friend list by gamertag. Global people lookup, remaining gameplay text entry, full composition support and device IME acceptance remain open.
- The iOS IPA (`docs/ios.md`) runs each Go core in-process from a linked C archive and loads
  carriers injected into the bundle. On an iPhone 18 Pro Max (iOS 27) it launches full screen,
  renders with Metal, signs in and joins servers, including a Java shader pack; servers that
  send large packs need the increased-memory-limit capability. The 120 Hz display link and
  Game Mode have no device evidence yet. Safe-area insets are not applied, so the Dynamic Island
  can cover HUD edges, and there is no render-scale option for the native 3× drawable.
  Menu fields and chat use the existing software keyboard input path. The docked keyboard
  reduces the UI viewport; a background tap dismisses the focused field or chat draft.
  Shader packs compile on a background thread on iOS, with cooperative heap and
  time checks; compiler faults can terminate the app. Device acceptance of this path remains open.
  Links open through UIKit; opening the device-code page from Accounts → Sign in → Open link
  has no device evidence yet.
  The game window attaches to a single UIKit scene to support iPhone Duo display changes.
  On-device first-run preparation,
  native crash capture, clipboard, local worlds and mods (no JIT) remain
  unavailable.
- Local mods and server experiences still need runtime/input isolation, reload/reorder/
  removal, consent, custom screen transitions and media qualification. Unmeasured shared
  Ordinary touch controls take focus only after a completed tap, preserving manual scroll positions during pending swipes.
  Menu text editors and Android in-game chat request platform keyboards again on field changes, chat opening and retaps; the platform Back key cancels chat and inventories at its place among keys and acts as a fixed Menu Cancel elsewhere. Android reads keyboard overlap from the active activity to reduce the UI layout viewport and reveal unchanged menu focus after resize; failed geometry reads warn once and temporarily use zero overlap. The People drawer filters the current friend list by gamertag. Global people lookup, Back during gameplay, chat IME composition, full composition support and device IME and Back acceptance remain open.
  Android tracks connected physical mice and alphabetic keyboards and switches gameplay between Touch and Keyboard & Mouse: keyboard or mouse activity, or a device arriving, selects Keyboard & Mouse and hides the touch controls; a gameplay touch outside UI, or the last device leaving, selects Touch. Keyboard & Mouse gameplay requests native pointer capture for relative look, wheel and button input, and releases it with gameplay capture. Desktop and iOS routing are unchanged. Incomplete: phone, tablet and ChromeOS acceptance with USB and Bluetooth devices, uncaptured mouse use in menus, and touchpad and stylus classification.
- The reusable Dragonfly client-part helper offers bundles and typed wire v2 messages;
  the local server imports the same implementation. Explicit world notices fence
  messages before notice admission until the client acknowledges that specific
  notice and invoke the existing client-part epoch callback, including
  same-dimension-type transfers. Size-bounded notices bypass data credits when their
  epoch exceeds the last acknowledged notice; equal and older epochs drop silently.
  Acknowledged epochs advance before transport handoff, allowing the next notice
  during a pending flush. Only acknowledgments of queued notices bypass server data
  credits; replayed acknowledgments consume the normal budget. One connection-owned state machine queues
  every committed admission, including repeated placements in the same instance, and
  publishes notices in order when active. Acknowledgments retire notices through their
  admission revision; aborting a preparation preserves every committed notice. Messages
  remain fenced until preparation ends and the notice queue is empty. Write failures
  end the optional session without retry timers. A two-world example uses upstream Dragonfly. Cold-client bundle hosting, generated application
  Go message bindings and live multi-client transfer qualification remain incomplete.
  during a pending flush. Only the outstanding notice's acknowledgment bypasses
  server data credits; replayed acknowledgments consume the normal budget. The
  server coalesces rapid transfers to the latest desired world, sending its next
  notice only after the outstanding acknowledgment arrives and keeping messages
  fenced throughout. Write failures end the optional session without retry timers. A two-world
  example uses upstream Dragonfly. Cold-client bundle hosting and live multi-client transfer qualification remain
  incomplete.
- The Bevy-free `launcher-host` service owns mod-library scanning, imports, file removal,
  update replacement and ordered publication. The app connects menu actions and supplies
  canonical package validation, registration edits and retirement acknowledgements.
  The Mods settings list starts with compact headers and opens one whole card at a time;
  actions and permission details remain inside that card. Permission customization offers
  Grant all when no grants are enabled, and Revoke all when any grant is enabled.
  Packet mods that read world data
  need complete chunks, so their connections disable the blob cache on both login legs.
  New packet grants take effect after reconnecting; sessions without packet mods retain
  caching. Live server qualification remains incomplete.
  Local mods and server experiences still need runtime/input isolation, reload/reorder/
  removal, consent, custom screen transitions and media qualification. Server Experience
  helpers have a restricted launch on Linux only (Landlock, seccomp, delegated cgroup memory
  and task limits, resource limits, descriptor audit, contained compilation, fault-injection
  tests); macOS and Windows refuse it, Linux without delegated memory and pids controllers
  refuses it, CPU time stays unbounded where the cpu controller is not delegated, path
  metadata, inotify and robust-list reads remain a known information leak, the Linux launch
  awaits independent security review, and the client does not call it, so production execution
  stays closed. Source polling
  reuses immutable source bytes and verified packages while their selected files retain the
  same identity and change timestamps, with content revalidated every two seconds (four
  normal polls) to catch writes with unchanged metadata on every platform. Authority changes
  and completed admissions wake the loader directly. Identical panel bundles share immutable
  resolved catalogs while a presenter retains them; each reload gets fresh publisher and
  input state, and unloading the last presenter releases the catalog. Local frame fuel
  overruns retain committed output and recover admitted code with committed preferences on
  the bounded loading lane; consecutive overruns quarantine the guest, and a successful frame
  resets the count. Other guest traps still quarantine immediately. Frame callbacks without
  synchronous decision exports retain async continuations across soft time slices, with
  frozen observations and output deltas until post-return succeeds. Committed drawing owners
  retain allocation and retirement state, and confirmed despawns reconcile in-flight actor
  references and mask members independently of candidate culling. Publication checks resource
  revisions and allocation identity without comparing mesh or shader contents. Late frame actions
  are dropped; authority changes and unload cancel without a fault. Decision-exporting
  instances keep synchronous frames. Scheduling accounts and the admission cursor follow
  stable guest identities across reordering. Removal and successful guest replacement retire
  the old account; rejected replacements retain it with the old continuation. Host-observed
  world entry admits one larger frame callback per mod and session, with one extra slot
  shared across mods per update. Frame callbacks charge the shared pool, carrying world-entry
  excess into later updates; suspended callbacks conservatively reserve a share on each
  serviced frame. Rotating the first callback prevents starvation without withholding fuel;
  input reservations and output authority retain load order. Filters and event handlers
  have independent limits. Regression coverage includes accounting, fair admission,
  precedence, lifecycle, replacement, recovery, scheduling account lifetime, renderer retirement,
  in-flight actor and mask culling, unchanged resource publication and discarded-token allocation. Execution of
  the new regressions, live overrun recovery, suspension pacing and slow-device qualification
  remain incomplete. Unmeasured shared
  blur, element blur, route exits and current-world visual integration remain incomplete.
- Granted interaction and terrain mods can submit bounded explicit block destruction batches.
  The host resolves current loaded cells and held items, retains game-mode edit permissions,
  and carries the batch through movement replay and cancellation. These explicit requests
  bypass local mining time, reach and obstruction; server acceptance and live qualification
  remain unverified.
- Granted mod input exposes raw physical holds, player bindings and finalized per-key
  gameplay admission. Both held lists retain the 64-key cap with deterministic truncation;
  overflow can differ from native gates. Desktop routing regressions cover consumption,
  rebind quarantine, UI ownership and device changes; live input qualification remains open.
- Generic resolved action filtering exposes synchronous module verdicts, retained
  releases and lifecycle reconciliation; timing and rates belong to modules, and
  attack and use pulses reach it as repeats. Local weather overrides retain
  transactional host APIs. Granted actor reach requests set the local pick and attack
  distance within the API bound, preserving attack eligibility, obstruction checks and
  ordinary block reach. Frame-scoped crosshair mining holds use that same interaction grant
  and ordinary held-mining admission, with no host target-selection policy. These contracts
  have offline behavior tests; populated-world interaction and rendering acceptance remain incomplete.
  Client parts now share personal-mod retained drawing, procedural materials, immediate
  primitives and local environment imports, with signed asset reads and an optional frame
  callback. Camera anchors admit celestial-scale scenes without terrain residency.
  Drawing authority and current actor identities bind together before initialization or any
  callback; unbound and stale contexts are refused. Session teardown, epoch actor
  context, actor-only snapshots, staggered initialization,
  fair frame callbacks and expanded triangle limits have regression coverage. Bundle
  admission and helper failures revoke only their producer; paused dispatch continues
  completion polling, and temporary culling preserves retained mask selections. Actor
  references stay live during callbacks and partial snapshot transfers. Native actor
  liveness admits references and mask selections independently of culling or prior
  publication; only confirmed despawns or world rebinds revoke them. Completion
  discards and counts stale actor references and their dependent draws without
  stopping the bundle. Declared bundle files are packaged once across screen,
  texture and drawing asset lists. Guest
  drawing imports share the receiver's per-bundle draw ceiling. Legacy scene objects,
  retained placements and immediate primitives share one immutable presentation
  snapshot and combined draw and triangle limits. Scene-only changes stream through
  that same atomic publication boundary. Immediate
  primitives share one admitted list whose allocation ranges survive layer merging.
  One frame publisher rebuilds anchor availability from all current contributors,
  including server-only configurations. One allocation ledger per bundle
  covers drawing, every view's resident instance capacity, masks and media textures;
  retired storage releases charges without new guest snapshots. Immediate and retained
  buffers defer growth until old storage retires when both allocations cannot fit together.
  Block-grid geometry and mesh clips have versioned contracts and resource admission.
  Grids reuse terrain meshing, native atlas and lighting, and share unchanged section
  output after edits. Bounded workers prepare meshes, GPU arenas and transparency order;
  clips intersect visible masks and give their contents independent depth. Async admission
  errors reach personal mods and helper client parts. The example exercises a three-by-three
  chunk view with lava and has headless acceptance captures. Hardware frame-cost qualification
  remains incomplete.
  Atmosphere and shader packs share time-override precedence:
  capture pin, personal mod, client part, then authoritative server time. Headless planet /
  star-cube rendering and F9 teardown are captured; hardware performance qualification
  remains incomplete.
  Source-driven mod projects generate typed Rust/Go messages, direction-checked sends
  and handlers on both halves, registry confirmation,
  compile-checked asset constants and paired `.cmod` packages through `devtool mod new/build`.
  Typed block/item declarations generate server registration and ordinary packs; installation
  feeds the existing local-server hosts, and `mod run` builds an isolated development loop.
  Each recipient retains messages, media, input and state in one callback queue during
  registry negotiation. Generated confirmations retry after send-budget refusal and
  expire with their connection or world epoch. Incompatible registries receive the server
  fingerprint and visibly stop the client part, clearing its queued callbacks.
  A shared Rust/Go rate contract charges
  native epochs and encoded fragment sizes, rejects impossible control batches, and
  reserves acknowledgment exemptions for outstanding notices. Confirmation replays
  the latest queued state once, then all callback kinds follow FIFO order through a fair recipient scheduler;
  traps preserve later queued work, stale world callbacks are discarded,
  and queue overflow visibly stops the affected part.
  Full rendered development-loop, complete server-helper delivery and personal-renderer port acceptance remain incomplete;
  see [mod projects](docs/modding/src/appendix/paired-projects.md).
  Server Experience block storage and player focus use bound world instances, with opening
  generations that invalidate stale callback work and migration from dimension-keyed stores.
  Server WIT 0.8 adds registered world definitions, instance creation/unload, typed scoped state,
  player observations and a transfer coordinator with departure epochs and source recovery.
  Coordinator moves, native teleports, sampled world swaps and reconnect placement use one admission path.
  Its session-pinned transport fences old input and sends; same-instance transfers explicitly
  synchronize position. Client-part activation shares that session's preparation and acknowledgment
  fence, which is retired on disconnect. Relocation state clears on every exit; a failed optional
  notice ends client-part authority without blocking native placement or later transfers.
  Pending logins stay separate from admitted sessions,
  so rejected duplicates preserve the connected player’s transport. Player saves resolve stable
  instance identities with a default-spawn fallback. Pending logins reserve their destinations
  through the handshake and revalidate before spawn; completion or failure releases only that
  login’s reservation. Unload also respects connected players and prepared transfers.
  Unload completes idempotent resource release after unbinding, even if its caller is cancelled.
  Durable records use synced atomic replacement; validated world metadata stays untouched.
  Opening fresh temporary terrain discards stale placement records and refunds their quota while
  retaining scoped state. Shutdown drains leave callbacks before store flush and world closure, including after worker cancellation;
  interrupted callbacks stay owned for drain retries, and undelivered final leaves fail the drain.
  Host cancellation retires the interrupted helper without consuming guest strikes or restart attempts;
  only guest budget and protocol failures consume strikes, while transport failures recover separately.
  Leave writes need no live world. Player callbacks retain the world tick captured with each observation.
  Server WIT 0.9 adds instance simulation ticks and cancellable timers through the existing
  callback queue, with unload pause, opening fences and counted overflow.
  Server WIT 0.11 adds registered entity resources and actor identities, world-owned
  generation-bearing handles, staged server movement and metadata, seats, steering and ordered
  entity events. Spawn handles retain their ordinal across coalesced block writes; teleports
  publish the requested velocity after repositioning. Moving actors retain the old chunk lease
  until framework membership migrates on the next entity tick; missing destinations retry
  independently of entity ticks. Actor and seat state are
  process-local; unload releases their chunk leases. Live removal callbacks retain surviving
  entities; closed openings retain historical observations and scoped private cleanup writes.
  Historical callbacks cannot spawn actors or change worlds.
  Collision declarations must fit the packet's centered width and height, with Rust and Go
  checked against shared cases; replicated scale applies to the dimensions once.
  Built-in appearance lookup has offline rig coverage without replacing custom artwork.
  The shared-ID ship sample, live seat
  positions/link acceptance and mixed-client rendering remain incomplete.
  Client epoch receipt, rendered destination readiness, crash recovery and live transfer acceptance
  remain incomplete.
- Mods can submit retained face-coverage rules under `render_material`: named block
  groups sharing face-relative neighbour predicates and three-by-three surface partitions.
  Full-cell, untransformed, non-occluding model faces with alpha materials retain pack geometry and UV mapping
  in the remaining patches. Selection, collision and destruction overlays are unchanged.
  World changes and rule removal restore ordinary meshing. Headless module captures verify
  activation, restoration, breaking and outlines; pack-reload and performance qualification remain open.
- The mod `presentation` capability sets native nametag parameters, ordered nametag visibility
  and overlay tint rules over generic actor selectors (hurt or not hurt for tints, Hide HUD
  for nametags), per-actor nametag and player-list annotation spans, item tooltip
  lines and clickable chat spans, merged across mods in load order. `facts` reads the pinned
  item, potion and effect tables and the installation's food; `player-state` reports the server
  world clock, totem activations as combat events and each admitted actor's life, which changes
  on every spawn and death regardless of distance. Retained combat events also expose the actor's
  life at commit time, with death events using the life after death. Offline regressions cover grants, bounds,
  merging, roster mapping and span placement. Tipped-arrow facts report the carried potion's
  durations until the native arrow duration is referenced, and displayed-client acceptance of
  the presentation parameters remains pending.
- Server WIT 0.10 adds cell overlays: Experience-registered overlay types, turned to a face, and
  item overlays drawn flat on a face, up to 12 per host cell, saved in the host's
  `CinnabarOverlays` block entity. Cinnabar meshes them with terrain, draws their items with
  block entities and picks them with the interaction ray; `on-interact` reports the click
  position and the picked overlay. Text overlays (AE2's monitor amounts) are not implemented.
  `meshing/overlays` measures a mixed section at 0.51 ms alone and 1.21 ms with 896 six-quad
  overlays (16-core development PC), about 0.8 µs per overlay on mesh workers. Headless captures
  of overlays on the developer client and vanilla-client
  confirmation that the unknown block entity and hidden palette entries leave the host drawn alone
  remain outstanding.
- The local server's Dragonfly fork (`cinnabar-mc/dragonfly`, pinned in `tools/localserver/go.mod`)
  requires unique network block hashes only when block ids are hashes; there, a colliding custom
  block takes the smallest hidden `dragonfly:network_hash_salt` state that makes its hashes unique,
  and clients learn the salted states with its definition.
- Native click caps and local weather overrides have transactional host APIs and
  offline behavior coverage; populated-world interaction and rendering acceptance
  remain unverified.
- Gameplay wheel observations preserve line/pixel axes under Controls authority.
  Transactional physical-chord reservations follow mod load order and suppress both
  hotbar input paths. UI and unfocused input stay outside the guest. Targeted regression
  checks are included; physical-device and multi-platform acceptance remain incomplete.
- Local weather overrides have transactional host APIs and offline behavior
  coverage; populated-world interaction and rendering acceptance remain unverified.
- Personal-mod mechanics capabilities (sprint and sneak intents, control modes that turn on
  toggle and always-sprint modes without turning off the player's own, use pulses, view
  tilt, the relayed and presented camera positions, loaded-block search and panel
  pointer and wheel) have host and adapter regression coverage. The tilt's sign
  follows the native damage shake. Populated-world and displayed-frame acceptance
  remain pending.
- A connected server can send a policy that stops whole personal mods by stable ID, lists
  modules and shared features for mods to turn off themselves through the ungated
  `server-policy` read, and stops native freelook while its key is held. It clears with the
  connection and never changes settings, grants or bindings. A stopped packet mod stays
  stopped until the next join. Offline regressions cover stopping, restoring, late loads,
  reconnects and identity. The client does not show the policy or its reason to the player;
  the official mod's use of the lists, an author command that embeds a mod ID and live
  acceptance against a server remain incomplete.
- Native extension UI and HUD APIs (JSON-UI surfaces, text metrics,
  projected values and bounded camera overrides) still need
  displayed-frame pacing and complete rendering acceptance. Packet extensions now
  present guest-computed detached views, extrapolated by velocity between callbacks,
  with exactly reported look capture, movement capture and view tilt through the
  shared camera owners. Offline regressions cover queued look and time across packet
  callbacks, retained camera baselines beyond the submission history, and text metrics
  across guest replacement and reload; interactive flight, perspective release, teleport and tilt
  acceptance remain unverified in a displayed client. Panel previews
  select named controls from the same mod's HUD surfaces and share retained gameplay
  artwork. Optional measured fitting sizes and aligns their painted bounds within
  tiles and sheet stages, retaining each visible instance's multiplier.
  Focused rendering and cache regressions cover visible previews;
  populated-world and displayed-frame acceptance remain pending.
  Personal panels can bind the host local player's name.
  Personal HUD editing belongs to the first-party mod; the host retains the shared
  geometry, snapping, history and chrome backend for the built-in touch-controls editor.
- Mods draw their HUDs as JSON-UI surfaces over gameplay: independent top-level controls
  are painted and cached on their own; roots with layered descendants or collection grids stay together
  to preserve paint order. Item and projected values resolve on the host,
  named controls embed in the same mod's panels, updates replace single control
  definitions and rebuild only the controls reading them, and mods read text metrics,
  the HUD root, their panel's layout and their callback's remaining fuel and hide
  vanilla crosshair, effects, sidebar and hunger. With crosshair inversion disabled,
  icons-sheet artwork uses RGB-weighted coverage so opaque black backgrounds remain invisible;
  standalone cursor textures retain authored alpha. Offline captures cover contrasting backdrops;
  Linux Vulkan in-world captures verify both inversion modes with a resource-pack cursor.
  Other platforms remain unverified for this optional presentation override. Offline paint,
  cache and benchmark regressions and ui-snapshot fixtures cover them; displayed-frame
  pacing and populated-world acceptance remain pending. Packet extensions now
  negotiate bounded detached-view and passive camera effects through the shared
  camera owners; interactive movement, perspective release, teleport and hurt-view
  acceptance remain unverified in a displayed client.
  Personal panels can bind the host local player's name
  and skin head, with neutral artwork when the identity is unavailable. Skin and
  session changes retire the previous portrait; full in-world acceptance remains pending.
  Embedded panel fonts admit covered Latin-1 and General Punctuation glyphs within
  the existing atlas bounds. Active native fields retain an accent focus border;
  focused regressions cover glyph fallback and steady-frame geometry reuse.
  populated-world and displayed-frame acceptance remain pending. Panel motion
  preferences now settle feedback, wheel scrolling and surface transitions
  immediately, retain prepared routes and apply across route changes.
  Surface scroll views can declare box and track hover and pressed states, a minimum
  box fraction, their wheel easing and a mouse auto-hide; offline regressions cover
  them, and displayed-frame acceptance remains pending.
  displayed-frame pacing and complete rendering acceptance.
  HUD layout editing stores nine anchors and GUI-pixel offsets after completed
  moves, resizes and nudges, with an additive anchored-layout read and normalized
  compatibility reads. Editor drags snap to neighboring cards, stacking gaps and
  host-supplied native HUD bounds, with edge distances and Shift snap bypass.
  The editor also retains bounded undo/redo history, per-card draft visibility,
  anchor and scale actions, live owner-scoped card updates and inspector bindings.
  Grid display and snapping have independent controls. Published cards can start
  hidden, and optional inspector dimensions place settings beside the selected
  card with viewport clamping and retained geometry bindings.
  Hidden card IDs have an additive result read; toast and anchor motion use the
  presentation clock. Displayed-frame pacing and populated-world Studio acceptance
  remain pending.
  Saturation overlays prepare source outlines on image workers independently of GPU-sheet
  capacity and area-filter them to the requested draw size. Paint skips pending sources,
  unions small masks within the visible viewport and atlas allocation budget, and draws
  ordinary prepared sprites. A small LRU reuses clamped source grids across GUI scales. Current and held-food
  coverage share one mask. CPU/GPU regressions cover tint, cropping, unequal translucent
  edges, independent shake, inversion and high-resolution minification; complete in-game
  and platform acceptance remain pending.
  The host layout editor, now used by the touch-control layout, keeps nine anchors,
  snapping, undo/redo, grid and inspector behavior; mods build their own editors.
  Its cards carry only placement, an optional title and a background; mods draw HUD
  artwork and icons themselves with generic primitives such as `cinnabar_vector_path`.
  Backdrop and element blur now limit downsampling to referenced mip levels and
  cache the admitted maximum blur. Pixel-equivalence regressions are included;
  executed GPU checks and measured frame-budget acceptance remain pending.
  Personal-mod dimension transfers retain guest memory and HUD surfaces while fencing
  world output and observations. Every callback suppresses world output during loading;
  native presentation parameters reset, and world projection bindings stay hidden until
  the guest republishes their anchors. Production-presenter regressions cover missing
  cameras, actor despawns, loading gaps and destination rebinding. Deferred catalog
  notifications survive while departed screen geometry and input are discarded.
  Connection and permission changes still require fresh
  guests; identical source replacements reuse in-memory compilation. Host regression
  and admission timing checks cover this lifecycle; fresh live transfer acceptance
  remains pending.
  Server-day HUD rows now consume scoped native clock observations and leave missing
  or stale clocks unknown. Clock/host regressions are included; executed checks and
  populated-world acceptance remain pending.
  acceptance remain unverified in a displayed client. Packet-extension world
  drawing uses the retained geometry/depth owners, actor-mask compositor and
  full-block highlight renderer. Headless camera, box/tracer and menu captures
  exist; actor silhouettes, coloured full-block highlights and broad platform /
  hardware-performance acceptance still require validation.
- Enhanced rendering remains restricted until its GPU faults and freezes are resolved.
  Diagnostics or bounded fixtures do not establish safe general gameplay use.
  Its MSAA nametag composite blends against resolved scene colour, so labels partly
  occluded by world silhouettes get a dark edge fringe; per-sample composition is incomplete.
- Experimental Java shader packs (Iris/OptiFine format) are built into every client channel.
  Shaders start Off. Terrain expansion currently needs nine compute storage buffers:
  six packed-chunk sources plus three job, vertex-output and atlas-remap buffers.
  Shader packs cannot load on adapters limited to eight; reducing that requirement remains open.
  Shader-only world sampling, GPU pipeline creation and pack-folder discovery
  are deferred until requested; a failed pack samples only the dimension its retry is keyed
  on, the reload key acts only with a selected pack and never lists the pack folder, and pack
  passes skip frames without a loaded pack or whose world is covered by the menu panorama or
  an opaque screen; that backdrop stays native and unshaded, as Iris shades only the level.
  On desktop and Android, CPU translation runs in an owned child process
  with a 2 GiB Rust heap limit, a 60-second CPU and elapsed-time limit, and bounded input/output.
  Cancellation kills and reaps that child; parser crashes fail the selected pack. Option-menu
  reads and translation on iOS run on an owned background thread with the same output cap,
  cooperative 60-second cancellation and a soft 2 GiB live process-heap budget. An active
  parser or blocking file operation must return before cancellation retires the thread;
  compiler faults can stop the app. Device acceptance of the thread backend remains open.
  Saved option files and generated helper copies have storage limits, and input files must be regular files.
  Option-menu reads use the same compiler limits; payload decoding stays off the UI thread,
  and closing the menu retires its reader before another starts. Accepted expression depths
  survive result transport. Unreadable render-side saved settings retain the default values.
  Render-view admission failures reach the pack picker and restore the native renderer.
  Pipelines the device rejects, including backend compiler failures such as FXC limits on
  DX12, fail the pack load (or drop that geometry draw) instead of stopping the client.
  DX12 and software adapters use integer-backed fused dot accumulation to preserve the
  reference hash rounding; other hardware backends retain native fused instructions. Those
  helpers loop over components and select instead of branching, so DXC compiles a large pack
  in seconds rather than minutes. Windows CI's D3D12 adapter returned NaN for a dot step with an
  infinite operand where binary32 gives infinity, and flushed a subnormal addend while keeping a
  subnormal product; WGSL permits both. Other non-finite samples on D3D12 are unchecked, and
  subnormal operands are only checked up to flushing. Hardware DX12 pack acceptance remains
  incomplete.
  Geometry draw pipelines build on worker threads (half the hardware threads), and the loading
  toast counts built pipelines. Retired loads cancel between GPU batches and between pipelines;
  a superseded load is left to stop on its own, so the next selection starts at once. Atlas
  builds cancel between source, pixel and upload stages, and one cancelled build retires before its
  replacement starts. Trusted helper shaders and their pipeline cache are created only when requested,
  then released after Off. Lifecycle conditions skip shader-pack system bodies in the main,
  extraction and render schedules while Off with no requests, including after unloading;
  open shader screens and unfinished import, option and removal workers keep their hosts running.
  Leaving the pack releases the nametag overlay layer, and shared actor, item,
  particle and block-entity artwork allows the raw `Rgba8Unorm` view only while a camera
  draws a pack, recreated when that changes. Import result queues are created only after
  an import request. The Shaders library lists Off and every pack in
  one list ending in an import target that opens the file picker for `.zip` packs and, on
  desktop, takes dropped zips and folders. Android shows an Import shader pack button and
  passes the loader's archive size bound to the document picker. The selected pack's card shows
  its load state and holds settings, reload and confirmed removal of imported copies and their saved settings.
  Incomplete: Android can add only `.zip` packs, because its document picker selects files
  and folder packs need a folder picker.
  Incomplete: matched shader-feature-off versus feature-on/no-pack startup, frame-time,
  memory and visual acceptance across supported backends. A matched software-Vulkan
  diagnostic pair has identical world pixels and GPU allocation totals, with no idle shader
  or pipeline creation. A headless software-Vulkan follow-up records zero idle shader-pack
  system executions after lifecycle gating; the scheduling conditions still run. Variable
  startup/menu timings and unmatched menu-preview phases prevent zero-cost acceptance.
  Hardware Vulkan, Metal and DX12 timing, memory and visual acceptance remain open.
  `shaderpack` loads packs,
  parses `shaders.properties`, options, Iris
  option menus, profiles and option files, evaluates custom uniforms and translates programs
  to validated naga modules, with calls ordered after forward declarations and generated
  helpers. Compatibility rewriting accepts empty top-level declarations, defers square roots
  of negative float literals, separates shared-memory array declarations, sizes unsized
  arrays from their constructors and folds typed scalar constants in array bounds.
  Function-local variables named after a struct type (`Face Face = ...;`) are renamed for the
  rest of the scope in which they hide that type. Names that GLSL reserved after a program's
  `#version`, such as `sample` before 4.00, are renamed unless used as qualifiers. Struct type
  references are renamed consistently, while uniform reflection and sampler property lookups
  retain the original names. Missing vertex varying locations receive zero outputs.
  Unresolved vertex variables receive numeric
  declarations from used fragment inputs, with zero initialization at user main entry.
  Compatibility-profile vertex stages other than `gbuffers_line` read declared core inputs
  (`vaPosition`, `vaNormal`, …) without explicit locations as GL's unbound `(0, 0, 0, 1)`,
  because Iris's compatibility transformers bind no vertex data to them. Explicitly located
  inputs remain bound.
  Incomplete: drivers may alias an implicitly located input onto another enabled array,
  which is not modelled; a fallback program drawing lines still leaves
  them unbound; and a core-profile stage that declares one and also reads its compatibility
  built-in still fails with duplicate locations.
  `sampler2D` uniforms Iris does not bind read texture unit 0 as in Iris: `colortex0` in
  full-screen and compute passes, the block atlas in geometry passes. Geometry texture
  image overrides share one binding across `tex`, `texture`, `gtexture` and `u_MainSampler`,
  including reads through unbound sampler names. Sampler resolution normalizes legacy
  names, then selects exact custom images, exact raw directives, plain unit overrides,
  built-in textures and finally the unit-zero fallback. Images and raw textures keep
  distinct reflected keys. Raw directives match the normalized name and shape, leaving
  other samplers on their original texture. Earlier stage flips release plain buffer
  overrides without releasing exact image or raw bindings.
  Iris preprocessing recovers empty expanded conditions, malformed conditional macro
  directives and unclosed groups at end of source. Settings properties keep their directive
  diagnostics. Compiler results carry shader modules without duplicate validation data;
  the host revalidates them when decoding.
  of negative float literals and separates shared-memory array declarations. As in Iris's
  JCPP, an `#endif` without an open block is skipped with its line. `program.*.enabled` rules
  govern only the folder they name, as Iris keys them by pack path. Missing vertex
  varying locations receive zero outputs. Compiler results carry shader modules without
  duplicate validation data; the host revalidates them when decoding.
  The render host runs Iris's frame (shadow, gbuffers for terrain, actors, block
  entities and the hand, deferred, composite and final passes, compute, custom textures,
  whose image bindings yield to a buffer an earlier pass of the stage flipped, and
  images) plus the pack-drawn sky, particles, clouds, weather, lightning, cracks and selection.
  Solid and cutout terrain report Iris's single `TERRAIN_SOLID` stage in both passes.
  Block, item, entity and biome ids and Java sky and fog colours come from the pinned
  Bedrock→Java mappings. The Shaders settings tab offers pack import, reload, load status
  and a Shader Pack Settings screen. Video links to Shaders and shows its renderer switch
  only when Enhanced is available.
  Triangle geometry shaders have compute expansion and an emitted-vertex reader;
  unsupported programs leave diagnostics in the pack status while supported passes run.
  Acceptance of this path remains incomplete. Other geometry topologies, interface blocks,
  layered outputs, non-literal layout values, full-screen geometry stages and geometry
  programs with pack storage buffers are unsupported.
  Incomplete: comma expressions containing void calls; per-sample (`sample`) varying
  interpolation, which translation drops; full
  GLSL preprocessing compatibility; in-game acceptance across packs and platforms (Metal is
  unverified); stage pre-flips (`flip.<stage>_pre.<buffer>`) and Iris's explicit-flip
  ordering; drawing the solid hand's glint before deferred passes; geometry-host composition
  of celestial layers, effects without depth writes and private-depth first-person scenes,
  which keep the native scene copy; legacy leather colour masks, dissolve pairs, beacon
  beams and additive rays, which keep native composition; autofocus on cutout
  pixels, liquids and entities; complete Iris type checking and target-dependent return
  overloads; array-bound folding of aggregate values and built-in calls; constant folding
  for half-float packing and bit casts. Java sky and fog time
  which keep the native scene copy; actor colour masks, multitexture materials, dissolve
  pairs, beacon beams and additive rays, which keep native composition; packs without
  geometry programs, whose `depthtex*` and `centerDepthSmooth` read the Vanilla scene depth
  with its translucent layers; computed custom uniform expressions using `centerDepthSmooth`
  beyond float aliases; complete Iris type checking and target-dependent return
  overloads; constant folding for half-float packing and bit casts. Java sky and fog time
  curves and sunrise colours remain provisional. Shared loose uniforms still need
  stage-local type and constant resolution, equivalent array declaration matching and
  isolation from unrelated stage globals. Whole boolean uniform arrays and partially
  indexed rows still need logical value conversion.
  Incomplete: in-game acceptance across packs and platforms (Metal is unverified); stage
  pre-flips (`flip.<stage>_pre.<buffer>`) and Iris's explicit-flip ordering; drawing the
  solid hand's glint before deferred passes; geometry-host composition of celestial layers,
  effects without depth writes and private-depth first-person scenes, which keep the native
  scene copy; actor colour masks, multitexture materials, dissolve pairs, beacon beams and
  additive rays, which keep native composition; native layers behind pack-rendered glass or
  water, whose final depth can hide those layers; autofocus on cutout pixels, liquids and
  entities; complete Iris type checking and target-dependent return overloads; constant
  folding for half-float packing and bit casts. Java sky and fog time curves and sunrise
  colours remain provisional. Pack rain samples a sheet scattered from the Bedrock rain
  sprites at `rain.png`'s size and streak density rather than Java's texture, and weather
  vertices carry open-sky light rather than each column's light.
  water, whose final depth can hide those layers; complete Iris type checking and
  target-dependent return overloads; constant folding for half-float packing and bit casts.
  Java sky and fog time curves and sunrise colours remain provisional.
- `registryc --kind java-mapping` generates `crates/assets/data/java-mapping-v2259.bin` from
  the GeyserMC data pinned in `assets/geyser-mappings-source.json`: Java block states, block
  tags, biomes and their colours, entity types and items for every Bedrock id Geyser maps.
  States Geyser never produces take the closest same-block state and are flagged approximate;
  Bedrock-only biomes and blocks stay unmapped. Java shader packs read it for their ids,
  biome uniforms and sky colours.
- Runtime pack compatibility still includes custom texture inheritance/tints, authored
  geometry and block/item component behavior beyond the currently supported cases.

Marketplace delivery implements account-scoped library transport, exact signed
release/hash verification, disabled installation with explicit permission consent
capped to the signed grants, signed revocation freshness and conditional library
removal. Compatible marketplace updates use the native supported API revisions,
require a signed matching API revision and honor mod check/automatic-install settings.
Unchanged or reduced grants fence predecessor admission while retaining its enabled
selection, drain final settings writes and atomically copy settings before transferring
enabled state, order and capped permission choices. Pre-transfer failures release the
fence; post-transfer retries preserve successor saves while retiring the old release.
Successor receipts retain pending migration and consumed website sends, so
periodic checks, manual requests and restarts resume interrupted migrations. Expanded
grants stage disabled beside the old version until Enable. Other local mods' declared update sources are ignored; only the official
package retains the revision-checked first-party update path. An initial website send
whose compatibility check or installation fails after handoff to the library worker
is not retried until an account change or restart. Production signing
public keys are pinned in the client. The in-game marketplace entry points are
hidden until the marketplace launches publicly. Mods retains account sign-in,
website sends, explicit permission review and local imports. Production deployment
and real-domain/cross-platform interactive acceptance remain incomplete; see
[marketplace installation](docs/marketplace.md). No vanilla parity gate is closed
by this optional client feature.

See [Android](docs/android.md), [iOS](docs/ios.md), [mods](docs/modding-spike.md),
See [Android](docs/android.md), [mods](docs/modding/src/appendix/paired-mods.md),
[server experiences](docs/server-experiences.md) and
[experience runtime](docs/experience-runtime.md) for existing implementation contracts.

## Acceptance and release qualification

Use the current [live-testing guide](docs/agents/live-testing.md) as the single owner of
reference hardware, frame/hitch, streaming, join and capture budgets. Capture the
rendered result on the relevant platform and scale; distinguish hidden-window pixel
coverage from displayed-frame pacing and OS input/focus evidence.
Opt-in stage profiling reports calling-thread CPU time beside wall time in slow-frame
spans, trace exports and developer-control state on supported desktop and Android
platforms. Missing or incomparable thread clocks leave wall time alone. Native clock
accuracy and sampling overhead still need hardware acceptance.
Android packaging has an opt-in optimized profileable mode with Rust line tables and
matching ELF build IDs in the diagnostic APK. Normal release settings stay unchanged;
full APK and physical-device profiler acceptance remain incomplete.

The scripted resident-render benchmark copies a frozen fixture and isolated user template,
flies real-time camera paths and exports exact interval statistics with native stage spans.
It rejects lost frame evidence and incompatible report conditions. An optional matrix crosses
graphics backends, culling modes and DX12 shader compilers and fails cells whose client reports
a different backend or compiler. No matrix has run on Windows hardware yet. The `ffa_crowd` scene
films 48 fighting players under a changing HUD, but has no hardware run or nightly job yet, and
`scripts/perf_paired.py` compares paired CPU runs by hand. Visible-cohort readiness,
authoritative streaming routes, GPU source-frame coverage, repeated-run confidence intervals,
shipping-artifact equivalence and hardware release qualification remain incomplete.

Compiled entities, blocks and icons share a compressed disk cache. Entries stream through
compression to and from disk, so storing or loading one stages no encoded copy of its
artwork pixels. Prepared actor artwork pages reference each pack entity and equipment
texture's allocation as a page layer instead of copying it, so session artwork pixels stay
resident once; the join peak on a 16 GB host remains unmeasured. Hits restore dependency
records; archive, session, startup artwork and device inputs invalidate affected entries.
Leaving for the menu retains only the newest server archives within a 128 MiB cap, with
their admission metadata and file hashes. Decoded and compiled session outputs are freed
off the frame and rebuilt on rejoin. Rejoin rebuild latency and menu-memory acceptance
remain unmeasured.
Decoded menu artwork uses a provisional byte budget of four full artwork atlases,
including spare pixel capacity and per-entry ownership costs. Current artwork stays
resident above that budget; older unused images are evicted by draw recency and decode
again on demand. Unresized 8-bit images convert directly to RGBA8 with unchanged pixels;
resizing and higher-precision input retain the float path. Menu route-cycle captures
must still qualify the retention budget, re-decode latency and memory savings.
Actor artwork uploads page rows within a per-frame byte budget, prioritizes current
demand and finishes pending uploads before prewarming more pages. Complete pages bind
atomically; compatible old pages stay visible during replacement. Artwork arrays
allocate exactly their source layer count. Skin slots
keep geometric capacity. Each artwork slot retains its own unchanged texture and bindings.
A new skin model or item mesh uploads only its own vertices and spans, keeps resident bone
slots, and rebinds only a buffer that outgrew its headroom.
Worker rig-plan preparation and measured cold arrival latency remain open acceptance work.
Hardware join and frame acceptance still needs the full capture matrix below.
Camera fire binding and diagnostic block names share the borrowed pinned identity
index instead of decoding block facts during frame publication. Empty diagnostic
snapshots do not prepare identities.
Original-image readiness retains HUD and inventory measurements when dimensions
stay the same. Metadata changes still invalidate their layouts and preparation.
Changing sessions resets container lifetimes so closed-inventory preparation can
run again before the first rejoin open.
Screen policy queries resolve inherited root properties without traversing unused
controls, and cache them for the same catalog and context as rendered screens.
Cold inventory updates, pack reload and hardware frame qualification remain open.
Resource-pack application snapshots share immutable dependency records. Reload
workers copy them when compiling changes, and old publication snapshots retire
off the frame. Hardware reload and complete join qualification remain open.
Joins prepare base entity expression analysis on their session worker. Authoritative
and spawner actor stores share that analysis while keeping separate actor state.
Display stores skip unused item tables; network stores build their item tables once.
Cold UI, pack reload and hardware join qualification remain incomplete.

Check deterministic work in CI: bounded queues, invalidation, stale-work rejection,
retained memory, allocations, uploads and unnecessary rebuilds. Measure release
performance on hardware; existing source refactors and unmeasured optimizations
remain incomplete performance evidence. Preserve packed terrain storage and shared
render resources while measuring implementation choices under the architecture policy.
Window-sized client targets share bounded allocation retries after memory exhaustion,
including hands, labels and the base UI raster. Enhanced water, shadows and shafts
disable sampling while their required targets are unavailable. Injected failures cover
recovery; real memory-pressure acceptance and recovery of Bevy-owned view targets
remain incomplete.
Empty terrain arenas return to their starting capacity after retained allocations and
submitted readers retire. Failed terrain growth retries once with unmapped host-visible
storage when the device enables that feature, with allocation and release counters.
Discrete-GPU memory placement, pressure recovery and frame-pacing qualification remain
incomplete; the existing device-feature defaults are unchanged.

Windows pauses raw mouse reports while a menu shows, since menus sample the cursor once per
frame, and runs a pending frame ahead of queued input once pointer moves have held it back for
1 ms. Frame pacing with an 8 kHz mouse remains unmeasured on Windows hardware, and in-world
screens with a free cursor still receive every raw report. Raw reports in gameplay are still
handled one message at a time and are not bounded the same way; buffered reads are unmeasured.
- [ ] GPU device loss is an app-wide gap: the renderer has no device-loss path or test seam, so no
  subsystem recovers a lost device. Pipelines, bind groups and uploaded textures, materials and
  Enhanced maps included, are lost with it.

Release qualification starts from a clean install and covers sign-in, a server,
a Realm and a friend's world, survival movement/building/mining/containers/crafting,
chat/forms, resource packs, and an offline local world followed by reload. Required
platform, parity and performance evidence must be complete for the claimed release scope.
Keep the completion ledger consistent with this checklist; no historical green test
or isolated fix silently completes the surrounding gate.

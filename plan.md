# Cinnabar roadmap

Implementation status and acceptance requirements live here. Change history is in [generated release
notes and merged PRs](CHANGELOG.md). The [completion
ledger](docs/evidence/phases-2-5-completion-ledger.md) records acceptance evidence; the [workspace
map](docs/architecture/workspace.md) explains code ownership.

## Maintaining this plan

- Update the existing section when scope, remaining work or acceptance changes. Say what exists
  before describing a confirmed behavior gap or missing verification. Keep entries short; detailed
  behavior belongs with its code or existing reference docs.
- Keep provisional behavior and missing evidence explicitly incomplete. A merged PR, passing unit
  test or refactor does not by itself close a parity or performance gate.
- Keep each phase requirement ID consistent with the completion ledger. The architecture check
  requires each ID exactly once in its owning phase below.
- Write a brief imperative PR title and apply one category label for release history. Do not append
  a PR diary here or maintain a second handwritten changelog.
- Keep internal research and agent reports in the private maintainer checkout described in
  [AGENTS.md](AGENTS.md). Earlier plan revisions remain in Git history.

## Current priorities

1. Identify and resolve confirmed terrain, actor, movement and UI behavior gaps with version-matched
   evidence. Bedrock 26.70 terrain parity is incomplete for disc presses and icicles. Ice crystals
   project through the amethyst-cluster twin; their retail rendering and interaction acceptance
   remains incomplete. Brittle ice still needs a movement parity check.
2. Qualify frame pacing, streaming, joining and retained memory on the reference hardware.
   Windows VSync queue depth uses coarse work estimates to try one queued frame and
   observed acquisition cadence to restore two. Failed probes back off exponentially;
   missing GPU samples leave the cadence policy running.
   Swap chain textures are acquired after the frame is prepared, so that work overlaps the
   wait. The effect on frame time is unmeasured on Windows DX12, Vulkan and Metal hardware.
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
   - VSync queue-depth control, frame-rate caps, capped input admission and Metal GPU admission are
     implemented. Displayed cadence, input latency, surface-reconfiguration stalls, macOS automatic
     VRR and fullscreen VSync-off cadence still need hardware qualification.
   - `devtool startup` measures launch milestones with warm and cold driver caches and carriers.
     DX12 keeps compiled shader bytecode across launches; its effect on Windows hardware is
     unmeasured. Other persistent built-in shader caches, background compilation of remaining world
     pipelines and release hardware qualification remain incomplete.
3. Verify complete session and input paths across supported platforms.
4. Simplify existing subsystem ownership without adding unnecessary crates or adapter layers.

**The unchecked boxes below describe full acceptance requirements, not absent features.** Terrain
rendering, movement, actors, chat, HUD, inventories and forms already have implementations. These
criteria come from the earlier plan and have not had a complete status audit against current code.
Check the implementation and later evidence before treating an inherited entry as new work. Missing
acceptance evidence means a feature is not fully qualified; it does not mean the feature is
unimplemented.

## Offline gameplay replay

Desktop keeps a rolling camera timeline, saves it with nearby terrain, and edits and exports clips
offline as silent MP4 with FFmpeg. Incomplete: world changes over time, actors, chat and coordinates
with their visibility options, audio, custom-pack fidelity, terrain beyond the saved area, saved
edits, moving the free camera by touch, opening and exporting on mobile, and device qualification.

## Phase 0 — End-to-end acceptance

- [ ] Complete a sustained streamed-world acceptance run: join, move at speed, and break/place
  blocks to exercise live remeshing. Resolve outstanding command/protocol conformance findings,
  classify every decode error, and qualify frame and mutation latency against the current
  [live-testing requirements](docs/agents/live-testing.md). Use the current headless client workflow
  for scripted tests; keep captures local.
  - The renderer-free client's attack, mining, use, container and form handling is unverified
    against BDS, Geyser and Lunar servers and has not been compared with retail Bedrock.
  - Opt-in packet captures retain pick geometry, input-frame identities and remote actor time. Live
    comparison evidence remains open.
  - Live custom-dimension transfer acceptance remains open. Without an overworld definition,
    Overworld, Flat and Void keep Y -64..320, so vanilla's 0..256 choices for them (a level flag and
    a base-game-version gate) are incomplete.

## Phase 1 — Core service

The Go core and local stream boundary are implemented. Keep authentication, encryption and upstream
transports with the core, and client behavior with Rust. Changes still need current protocol
conformance, bounded framing and lifecycle coverage. The pinned target comes from [the target
manifest](assets/bedrock-target.json).

- Batch intake validates full replay movement bursts without a packet-count cap. Live replay
  seek/teleport qualification and version-matched native batch-size acceptance remain incomplete.
- New matchmaking, stonecutter selection, cursor dragging, block passengers and registered audio
  packets are decoded, counted and skipped until their client features are implemented.
- Fire and wire connection states have empty collision; their collision, selection and
  connection-rendering acceptance remains incomplete.
- Disc presses and icicles remain reserved because their new state geometry is unverified. Their
  collision, selection and rendering acceptance remains incomplete. Reserved states, including
  education blocks such as underwater TNT, draw full cubes of the pack's `missing_tile`; their real
  art for packs that do describe them is not mapped.
- Native acceptance of the combined hotbar-slot renderer, retail resource-pack and full-client
  acceptance remain incomplete. Frostbite presentation, freezing potion facts and ice-ball targeting
  and use behavior remain unresolved until their native dispositions are verified. Aux-state item
  routing retains the legacy owner catalog and needs current-version acceptance. Brittle ice, ice
  balls, ice crystals and icicles retain missing-item presentation until their current pack routes
  are verified.
- Invalid saved tokens recover through device sign-in. Live Windows recovery acceptance remains
  open.
- Login claims report a compatible platform, detected hardware model and stable install ID. Linux
  claims the Windows desktop platform because Lifeboat rejects its Linux device claim; live Linux
  authentication through StartGame is verified, while full-client rendering and acceptance on other
  servers remain incomplete. Xbox sign-in still uses the Android OAuth registration; native Windows
  device authentication and other platform registrations remain incomplete. Live acceptance of
  native device claims across platforms remains open.
- Offline logins derive a stable UUID from the install device and persona spelling. Unusable
  profiles stay ephemeral and earlier random UUIDs are not recovered. Rendered pause-menu reconnect
  acceptance remains open.

## Phase 2 — World rendering

Implemented: [terrain meshing](crates/meshing/src/lib.rs), [packed biome
storage](crates/world/src/biome.rs), [biome tint preparation](crates/meshing/src/biome.rs), and
[cloud](crates/render/src/cloud_render.rs) and [weather](crates/render/src/weather_render.rs)
rendering. The criteria below concern complete target coverage, native comparisons and resource
qualification; they do not imply these systems need to be written.

Render Resolution (10-100% world resolution, FSR1 upscaling, device-tier default) and Video presets
sized by `HardwareTier` are implemented. Incomplete:

- The tier budgets, the 50% floor and upscaling cost need frame-time and image checks on Low and Mid
  hardware, including fullscreen transitions and moves between displays. Preset tier sizes need
  frame-time and memory captures on Low, Mid and High hardware.
- Dynamic Resolution is an opt-in client option, off by default, with no Bedrock parity claim. It
  runs only in the native Vanilla renderer because a size change rebuilds shader-pack and Enhanced
  view resources. Hardware captures are still missing: the hitch of each step, HUD sharpness on the
  first step from 100%, and 5-minute GPU-bound and CPU-bound stability on DX12, Vulkan, Metal and
  one Android device at 1x and 2x MSAA. iOS GPU timing is unverified.
- Displayed surface recovery on Vulkan, DX12 and Wayland, oversized native-window resize,
  displayed-frame pacing and complete resize/platform acceptance remain incomplete.
- Entity Distance (50-100%, default 100%) limits non-player entities and dropped items without
  affecting picks, hitboxes or ticks. While a mod may outline actors, only dropped items follow the
  slider. Frame-time captures in a mob farm remain outstanding.
- The optional `render/frame-generation` build feature has no production caller or Video control.
  Runtime composition, scheduling/bypass policy, latency, hardware cost and platform visual
  acceptance remain incomplete; see the [backend
  contract](crates/render/src/frame_generation/README.md).

### Terrain, materials and biome acceptance

- [ ] Close server-pack block and entity material parity. The behavior baseline, native evidence and
  confirmed gaps are tracked in the [material evidence matrix](docs/evidence/material-system.md); a
  row closes only when it is `implemented` with a named test. The entity material declaration,
  definition and name bounds are unverified implementation limits; past them a material draws
  without one. A Graphics Mode change applies from the next pack application, not to the packs
  already loaded.
- [ ] Server block texture-set surface layers that do not fit the overlay's remaining terrain byte
  budget or page capacity are dropped, and their set draws colour only. That budget is an
  implementation limit, not a verified native one; deferred or streamed admission of the remaining
  layers is incomplete. Only the disabled Enhanced renderer reads these layers.
- [x] Cinnabar material binding conditions: block bindings take a `condition` evaluated once per
  block state. Entity bindings take none: the schema rejects one, and the client binds
  unconditionally and counts it.
- [ ] Stencil state stays partial: entity materials carry the complete stencil fields, but scene
  depth has no stencil aspect, so stencil tests and writes are not rendered. The stencil rows close
  only with a stencil-capable scene depth target.
- [x] Material robustness covers malformed or removed packs, back-to-back generations and adapters
  that cannot represent a material. Device loss is an app-wide gap tracked under acceptance and
  release qualification, not a material one.
- [x] Offline material previews are not planned: `ui-snapshot` owns no actor or terrain pipeline.
  The developer-control snapshot's `materials` section explains a live session's choices.
- [ ] Material performance acceptance is missing. The join, streaming and frame-budget gates in
  `docs/agents/live-testing.md` need release captures on the reference M3 Pro and low-end laptop
  (pinned 30-player replay, three 120 s runs, cold and warm caches, Tracy with GPU timestamps); none
  exists yet.
- [ ] Close the opaque texture slice with matched native views, full-view remesh qualification, and
  fresh combined memory and steady-CPU measurements. Furnace, blast furnace and smoker native visual
  comparison and runtime replacement-pack acceptance remain open.
- [ ] Close cutout-cube and leaf visual acceptance. Preserve independent geometry, occlusion and
  cave-connectivity semantics, packed quads and coverage-preserving mips. Matched-background and
  complete replacement-pack acceptance remain open.
- [ ] `P2.5-NATIVE-BIOME` — Qualify existing biome palettes and grass/foliage/water tinting against
  native output while preserving packed storage and the shared quad contract. Matching colour at
  negative coordinates against a retail capture remains unverified. Terrain particles use the
  dimension biome fallback until their column is published; initial-join rendered colour acceptance
  remains incomplete.
- [ ] Confirm or replace provisional biome blending using version-matched radius and kernel
  evidence. Cover abrupt boundaries, special foliage, custom-biome fallback, missing neighbours,
  replacement, teleport/eviction, GPU output and performance.

### Block-family and gallery acceptance

- [ ] Qualify static/non-cube models, blend/water and flipbooks, including native presentation and
  animation. Identify unsupported states before adding implementation.
  - Hopper geometry is a provisional fallback; matched dimensions, lighting and replacement-pack
    acceptance remain incomplete.
  - End rods: matched final-frame outlines and third-person held-item qualification remain
    incomplete.
  - Chests: matched chest-particle presentation and custom destruction overrides remain incomplete.
  - Mining particles: matched in-world capture acceptance remains open.
- [ ] Qualify legacy particle events (`LevelEvent` `0x4000 | type` and 2009), which use the native
  `ParticleType` enum. For types without a dedicated handler, native emits one particle manually;
  Cinnabar runs the pack emitter instead, so burst counts may differ, and dragon breath (49) stays
  unmapped because its lingering emitter needs cloud variables. Types 1, 25 and 52 have no
  identified native handler; the 1.26.60 client handlers are not yet compared.
- [ ] Close straw-bed native-gallery and replacement-pack acceptance. Sleeping and in-game breaking
  cracks remain unqualified. Beacon base/core/shell compilation remains provisional: the base's
  0.1-pixel bottom offset rounds to the model grid; matched world and replacement-pack captures,
  carried-item presentation and finer coordinate precision remain open.
- [ ] Qualify compact templates for slabs/stairs, thin attached faces, paired doors, trapdoors,
  connected panes/fences/gates and static chest/sign models. Check existing coverage before
  implementing a missing case. Keep conservative culling and connectivity until exact face-coverage
  behavior is verified separately.
  - Inventory fences: Acacia texture-boundary sampling remains unqualified.
  - Native wall/gate inventory parity and fresh integrated-frame acceptance remain unverified.
  - Bamboo fences and gates: exact compositing bytes and replacement-pack acceptance remain open,
    the down/up quarter-turn direction of turned rail and slat tops is unverified, and world fence
    rails omit the outer end faces.
  - World walls: complete wall material, lighting and gallery acceptance remain open.
- [ ] Qualify weeping and twisting vine placement prediction. Slabs and other partial supports wait
  for the server, and full blocks that vanilla rejects, such as invisible bedrock under twisting
  vines, are not yet excluded.
- [ ] Predict bed placement. Door and bed items report a local placement, but beds are drawn only
  from the server's update: native places both halves and colors them locally, and a prediction
  needs the same block entity color. The local room check accepts any non-empty support; stricter
  native support and liquid rules remain unverified. The red default for a bed with no known dye and
  the break-crack height are unverified against native, and a foot entity in the neighbouring chunk
  recolours the head only after the head's own chunk next changes.
- [ ] Close paired-door presentation and interaction acceptance. Remaining: lower/upper state
  resolution, cross-subchunk neighbours, missing pairs, highlights, cracks, directional
  replacement-pack artwork and native-server toggle/picking input. Hand-use prediction's matched
  server and artwork acceptance remains incomplete.
- [ ] Close redstone component visuals. Remaining: the bar a locked repeater shows instead of its
  delay torch, which needs a neighbour check.
- [ ] Close barrel/trapdoor visual acceptance, including facing/open states, grain, carried items,
  edge UVs, replacement materials and different texture resolutions.
- [ ] Close chorus visuals. Drawing selects arms from the neighbours, as the 26.30 reference does; a
  1.26.61 server keeps the connection states set the same way, and whether the 1.26.60 client reads
  them instead is unverified.
- [ ] Close sculk block visuals. Tendrils ignore the dimmer vertex colour of the inactive and
  cooldown phases, and calibrated sensors keep their provisional shape without tendrils, crystal or
  facing-mapped faces.
- [ ] Close directional cube face mapping. Furnace-family cubes, looms, stonecutters, pumpkins,
  observers, crafters, dispensers, droppers, pistons, jigsaws and vaults select faces from their
  state. Native-server captures remain. Piston gaps:
  - Arm collision and pushes follow simulated progress as the native client does; arm rendering
    still follows the reported progress and wall time.
  - A local BDS 1.26.61.1 keeps a player standing on an extending upward arm inside its head and
    corrects the lifted client back down once; whether the vanilla client draws the same correction
    is unverified.
  - Unverified: the client tick order of arm updates against the player's move, pushes while
    immobile or riding, chunk-resend actor lifetime and camera collision against arms.
  - Moved-block (`MovingBlock`) collision, carrying, pushing and slime bounce are not compared
    against a recording. A carried block collides as one box around its own shapes, which is
    provisional for blocks whose native box differs.
  - Incomplete: a push of more than half a block plus half the player's height, which native starts
    with a teleport when the way is clear, camera collision against moved blocks, and `MovingBlock`
    rendering.
  - The body's up and down faces keep their own UV table, not yet reconciled with the shared flips
    for cropped spans.
- [ ] Close chiseled-bookshelf native-gallery acceptance with two consecutive exact GPU-completed
  model-stream witnesses.
- [ ] Close resin-clump native-gallery acceptance with two consecutive exact GPU-completed
  model-stream witnesses.
- [ ] Close selector-alias opaque-cube acceptance for axes, TNT and deprecated states, with matched
  views and two consecutive exact GPU-completed cube-stream witnesses.
- [ ] Close cactus overview, stacked, grazing and inset-top presentation acceptance, with stable
  exact model-stream witnesses and zero contamination counters.
- [ ] Close cake presentation at representative bite states, with stable exact model-stream
  witnesses and zero contamination counters.
- [ ] Close candle and candle-cake native-world presentation acceptance, including smoke and flame
  placement against a native view. Isolated composite geometry and texture fixtures do not establish
  the full result.
- [ ] Voice the lit candle's ambient crackle. The callback consumes the shared roll, but no ambient
  block callback routes a sound to the audio engine yet.
- [ ] Close farmland presentation at representative moisture states, with matched native views,
  stable exact model-stream witnesses and zero contamination counters.
- [ ] Close crop comparison, sub-unit sprite geometry, atlas-edge UV calibration and torchflower
  positional variation. Earlier bounded artwork fixes do not close this scope.
- [ ] Verify nether-wart geometry and selector acceptance independently of other crops.
- [ ] Select terrain-array entries for the remaining block classes. The families in the input
  crate's open-array check (copper bulbs, cocoa, eggs, nether wart and others) still draw entry zero
  until each class's variant source is verified.
- [ ] Close all fixed slab/stair gallery poses with exact GPU witnesses, matched native views and a
  clean mutation-to-visible/performance run. Isolate backend/presentation faults from geometry; do
  not mask them with speculative renderer changes. The registry-wide geometry guard does not close
  visual acceptance.
- [ ] Close vine attachment-mask, neighbour, connectivity and texture/UV acceptance. Adjudicate glow
  lichen and sculk vein separately rather than assuming identical rules.
- [ ] Close the exhaustive residual-family inventory for the pinned target. Every non-air state
  needs an authoritative accepted visual; provisional fallback does not count. Require zero
  diagnostic/provisional-fallback counters and current resource-cost evidence. Leaf litter's matched
  native visual and replacement-pack qualification remain incomplete.
- [ ] Close thin-fence native acceptance. Glass-pane rails stay unculled and one-sided: native culls
  them only against neighbours that hide them anyway, and its blend-layer backface state is unread.
  No side-by-side native render has been compared yet.
- [ ] Close coral-fan native placement and rendered acceptance for floor/wall orientations and
  replacement-pack artwork.
- [ ] Close tripwire-hook native placement and rendered acceptance across facing, attachment and
  signal states.
- [ ] Close shelf native-gallery acceptance across poses and powered states, and read the 1.26.60
  client's shelf tables. Bounds, front selection and face regions match the 26.30 native tables.
- [ ] Close shelf native-gallery, pack-pixel fidelity and live replacement-pack acceptance.
- [ ] Close scaffolding foot-ring support: the world model selects its foot ring from the fire
  top-support fallback or scaffolding below, which approximates the native block property across
  non-cube blocks. Top and bottom culling against neighbouring scaffolding has no native comparison
  yet.
- [ ] Close the static-sign gallery and native visual acceptance.
- [ ] Establish exact standing/hanging sign board, post and support geometry, UVs and GPU/native
  evidence. Provisional dimensions are not final geometry parity.
- [ ] Complete every exact-state GPU gallery page for the pinned inventory, with exact palette
  readback, two consecutive completed frames and matched native views. Derive page/state totals from
  the current inventory; support fixtures do not count as targets. The local server's block-gallery
  fixture enumerates raw palette states; strict GPU witnesses and complete visual acceptance remain
  open.
- [ ] Verify the separately versioned block-entity inventory and renderer manifest, including chunk
  NBT, live updates, required variants and explicit GPU/no-draw evidence.
- [ ] Close every registered block-entity renderer route, gallery builder, required NBT variant and
  strict-final witness without deferrals.
  - Chalkboards: per-face UV overrides, default-pack resource coverage, text rendering, editing,
    placement and interaction semantics, complete native galleries and Windows resource
    correspondence remain incomplete.
  - Bells: native visual comparison, the frame's render layer and which server update starts a ring
    remain unverified.
- [ ] Qualify the provisional block-entity carrier/render pass across its supported families,
  updates, animation and item contents; implementation alone closes no gate. Banner and spawner
  native visual and hardware frame qualification remain open. Standing on an opening shulker lid
  still needs retail acceptance, and local actor displacement needs matched interpolation-timing
  acceptance.
- [ ] Close protocol/content integration findings and required upstream fixes through the current
  PR, review and acceptance workflow. Follow the current branch policy.
- [ ] Verify invisible-block presentation (barriers, light blocks and structure voids). Remaining
  gaps: the main-hand-only held check, the unidentified level-renderer options and services that
  also gate or force the layers, the near-chunk limit, sprite size and alpha cutoff are unverified
  against native code, and native frame comparison is missing.
- [ ] Detail quads that native tessellation draws after a cuboid without a new vertex colour or
  light keep the last drawn face's shade and final vertex light. Bamboo leaves, lantern handles,
  candle-cake wicks, sea pickle caps and tips, brewing-stand panels and the stonecutter saw and
  candle wicks do this. Inset cuboid faces, such as bamboo stems and candle sides, still pick the
  nearest AO corner instead of interpolating across the face with the stalk's random offset, so the
  inherited light can differ from native.

### Lighting, atmosphere and publication

- Ordinary cube, model and liquid terrain reads encoded fog prepared once per atmosphere upload.
  Matched-output GPU timing and Metal acceptance remain incomplete; encoded attachment output and
  material specialization are still unqualified.
- Chunk occlusion culling is on by default, with a Video toggle for comparison, and hides only
  sections proved invisible. Indirect draws, Hi-Z cost calibration and opt-in Vulkan raster
  occlusion (`CINNABAR_TERRAIN_RASTER_OCCLUSION=1`) are implemented. DX12 hardware frame-time and
  visual acceptance, and matched-output frame-time and movement qualification, remain open. No
  hardware cost calibration or default change is qualified; raster occlusion stays off by default
  pending hardware acceptance.
- Terrain sections wholly past opaque fog are not drawn when the backdrop behind them is flat fog
  colour. Matched live captures and frame-time measurements are pending.
- Sorted water draws coalesce adjacent contiguous reference ranges. Matched-scene encoding-time and
  target-GPU qualification remain incomplete.
- [ ] `P2.7-ATMOSPHERE` — Complete lighting, day/night, sky, fog, weather and cloud acceptance,
  together with the remaining terrain publication and remesh qualification.
  - Whether the game clears a server fog stack on a dimension change or respawn is unverified; it
    lasts until the next stack or session.
  - Vanilla dynamic light (default off, on in Quality and Ultra) is a lightmap-based prototype. Its
    strength/radius curve (2-8 blocks) is an incomplete approximation pending a version-matched
    behavior reference; source color is fixed, there is no occlusion or shadowing, the first-person
    hand keeps vanilla lighting, and shader-pack and Enhanced renderers are not integrated. Rendered
    texture contrast, source blending and performance acceptance remain incomplete.
- [ ] Classify and remove moving bands/static under camera motion using coherent resident, frustum,
  submitted and GPU-completed identities. Change culling only when evidence proves a missing draw.
- [ ] Run identical-scene release FIFO/Immediate presentation comparisons and fix the demonstrated
  source of the artifact.
- [ ] `P2-CHUNK-PUBLICATION` — Qualify initial publication, steady streaming and full-view remesh
  against current frame/join/streaming budgets. Attribute decode, light readiness, queue wait,
  worker time, upload, submission and present latency independently. Bounded scheduling,
  publication, eviction, upload and recovery are implemented; see the [chunk-pipeline
  architecture](docs/architecture/chunk-pipeline.md). Open:
  - Hardware dirty-to-visible latency, matched burst-frame, streaming and join qualification,
    saturated-producer frame and service-reclaim qualification, and matched-output preparation
    captures.
  - Hardware allocation, idle-memory and return-to-flight measurements for meshing workers.
  - Terrain requests carry at most 1,024 positions, because common server software disconnects above
    that. No retail side-by-side run has covered request splitting or retry timing, so both remain
    unverified.
  - Newer SubChunk terrain replaces an older reply still waiting for blobs. Vanilla discards a
    second reply while the first waits, so replacing is a deliberate choice for servers that answer
    misses with new replies. How vanilla orders block updates and full columns behind missing bodies
    is unverified, and no retail side-by-side run has covered this.
  - The cache recovery interval is an internal liveness policy. Recovery of a permanently missing
    full-column body and sustained high-speed hardware qualification remain open.
  - On a cold first column, the one-shot loading completion can be sent after the recovery interval
    while presentation and movement wait for terrain. A stalled writer or reader can still
    initialize early. This timing is provisional and remains unverified for parity.
  - Sparse startup completes without a publisher update after decoded, streamed and rendered work
    drains. Empty-world initialization is verified; complete server-form and gameplay acceptance
    remains open.
  - Native low-memory recovery acceptance for failed terrain generations remains open.
- [ ] Close far-terrain hardware and visual acceptance. The planned far-terrain code is complete and
  Off by default; no capture or profile exists yet.
  - Required: owner-approved captures of transitions, both layers and End islands; on/off profiles
    at 32+ chunks with quad counts, frame cost and tier budgets on UHD 620 and Metal; a flight at
    128 blocks per second without a hitch; a comparison with the retail Bedrock client in the
    Overworld and the End; and a live capture under an
    [opted-in](docs/reference/shader-pack-far-terrain.md) shader pack, with one that has not opted
    in showing no change in frame cost.
  - Known limits: the Nether and custom dimensions have none; a Java shader pack's `dh_*` programs
    are not run; Overworld caves buried over 32 blocks under a column's lowest surface are not
    stored; columns cached before ice and glass had their own kind draw them solid until seen again;
    far water hides more of its bed with depth, unlike near water; snow building up on seasonal
    leaves in a storm does not reach far tiles until the next reload; light is an estimate until a
    lit column is summarised again on leaving full detail or the loaded area; and tier ceilings are
    chosen from tile counts, not hardware captures.
- [ ] Close mesh-neighbour readiness acceptance with slow-delivery and seam coverage. Distinguish
  eligible horizontal columns from the provisional full-neighbour/quiet-time fallback; its timeout
  is not established native behavior. New columns within two chunks renew it, so slow delivery can
  still mesh a chunk before the next ring reaches it.
- [ ] Close publisher membership/retention acceptance using FIFO-committed announcements and epoch
  identity. Keep raw-radius classification and confirmed player interest separate; no single
  enumerable Euclidean disk defines all server cohorts.
- [ ] Recheck reported sun/moon background rectangles and filter-edge artifacts using decoded pinned
  pixels and mip-edge tests across bright/dark skies and every moon phase. Fix any reproduced
  defects before closing their acceptance record.
- [ ] Close fresh release/native sun and moon comparisons, including horizon and filter-edge cases,
  before completing the visible-defect gate.
- [ ] Close precipitation geometry, wrapping, UV, occlusion, density and smoothing acceptance.
  Native wind/permutation, turbulence, block-light tint and view flags remain unqualified where the
  current implementation is provisional.
- [ ] Close volumetric cloud/layer acceptance from above, below, within and at grazing angles,
  preserving world anchoring, weather/fog fades and bounded GPU work.
- [ ] Recheck cloud scale, thickness, silhouette, shading, motion and seam differences with a fresh
  accepted native comparison gallery; resolve reproduced discrepancies. Deterministic mesher tests
  do not establish the rendered comparison.
- [ ] Confirm cloud texture scale, height, face shading, drift, day/weather/sunrise colour and
  distance-fade behavior for the pinned target. Historical profile approximations remain incomplete
  until calibrated against that target.
- [ ] Independently review and live-verify the final finite-cloud result.

The [family inventory](docs/phase-2-family-inventory.md) is a historical baseline; regenerate target
inventories from the current manifest before qualifying them. See the [rendering
reference](docs/reference/rendering.md) and [chunk-pipeline
architecture](docs/architecture/chunk-pipeline.md) for detailed contracts.

## Phase 3 — Movement and the local player

Implemented: [movement, collision and prediction](crates/sim/src/lib.rs), [semantic
input](crates/input/src/lib.rs) and the [client interaction
adapters](crates/client-interaction/src/lib.rs). Open acceptance is a broader claim than the
presence of these features.

- [ ] `P3-MOVEMENT` — Close movement, collision, prediction/correction and live-server acceptance
  for the pinned target. A server-compatible run is not full native parity.
- [ ] `P3.4-INPUT-CAMERA` — Close semantic input, camera and device-specific behavior. Touch remains
  open even when an owner-deprioritized touch witness does not gate a narrower scenario verdict.

Historical movement acceptance scope includes sprint/double-tap/toggle timing, forced sneak/crawl,
mode entry/exit, flight, swimming/gliding, liquid correction and scaffolding descent. Reconcile each
case with current code and evidence before calling it a missing implementation. Near-contact
collision fixes do not establish complete collision-engine parity.

Evidence so far: local physics replays one recorded 1.26.70 session with identical positions, deltas
and move vectors, covering flat walking and sprinting, sneaking, low openings, ledges, still water,
creative flight, teleports, knockback, position corrections, and moving while attacking and mining.

Movement and collision:

- No such comparison, so unverified: the attack and mining packets themselves, gliding, riptide,
  climbing, scaffolding, flowing liquids, bouncing blocks, touch, gamepad, server friction, air drag
  and bounciness attributes, a full session of matched input packets, and the raw jump and sneak
  flags under a server input lock.
- Auto-steps ignore ceilings above the starting head along the path. A retail packet comparison of
  that step is outstanding.
- Moves eject the player from overlapped blocks for two ticks, or push toward closest space under
  the server's flag. Only a teleport into one block has a retail packet comparison.
- Against BDS, retail enters a 1.5-block opening on the tick sneak is pressed, one tick before
  Cinnabar, and what selects between the two orders is not identified. The riptide release tick,
  open flowing water and the tick powder snow and soul speed change the speed attribute also still
  draw small corrections.
- Lava's pull on a submerged player whose gravity the server cleared is unverified. Movement speed
  attributes above 32 are ignored to keep collision queries bounded; vanilla's limit is not
  confirmed.
- Water currents: a custom block's `minecraft:liquid_detection` component is not read, and
  `red_shrub` is assumed to let water past like other plants.
- Unverified: the tick a crawl resizes the player, lifts by a piston whose arm block arrives a tick
  after it moves, and the position change when farmland is trampled.
- Live strict-server acceptance of the surface-exit and wet-jump [sprint
  stops](docs/reference/swimming-trigger.md), and native rendered acceptance of server sprint resets
  and corrections, remain outstanding.
- Elytra: rendered acceptance of sprinting and Speed-boosted glide camera motion remains
  outstanding. Whether an Instabuild glider's jump-held climb reads the glide flag before or after
  the same tick's stop check is unverified.
- Rockets carrying an owner in actor data are hidden as attached; that mapping is inferred because
  the native query body was not readable.
- First-tick terrain seeding, coordinate/query recovery and broader custom geometry remain
  incomplete.

Local presentation:

- View Bobbing offers Off, Full and Minimal. The vanilla `third_person` preset's
  `minecraft:camera_player_bob` component, which would also carry hurt and death camera motion, is
  not yet confirmed (incomplete). In-world rendered acceptance evidence remains outstanding.
- Spectator camera: the view ends once the watched player leaves the server's tracking range.
  Real-GPU rendering, remote servers and sneaking, swimming or gliding targets remain unverified.
- The HUD paper doll still draws an elytra as chest armor boxes, not the attachable's wings; that
  remains a confirmed gap.

Touch and aim:

- Picking from the camera origin in third person, the idle selection between touches and
  camera-actor substitution remain incomplete for the touch and classic control modes.
- Mining drags turn the view from their first movement. Incomplete: other world fingers turn only
  past a travel threshold and a use hold ends there, while vanilla turns from the first movement and
  keeps either hold pressed until the finger lifts.
- Incomplete: a touch control pressed twice within one frame presses once, as touch has no ordered
  event stream like desktop, and a control handed from one finger to another stays held instead of
  releasing as vanilla's does.
- The touch control that toggles flight height, and touch descend, are missing.
- Keep raw, analogue and processed input semantics distinct.

Vehicles:

- Boats are client-predicted; rendered BDS acceptance covers straight and turning rows. Whether
  vanilla sends the paddling input flags from the keyboard, and how it handles server motion of a
  predicted boat, are unverified. Horse prediction and boat-to-boat collision remain open.
- Boat hulls draw vanilla's depth-only water box. Incomplete: vanilla drops the box while the block
  above the boat is liquid, and Cinnabar does not yet. A shader pack that draws water still shows it
  in the hull. Authored hulls get no box, which is unverified against vanilla. Depth-tested mod
  highlights leave out the parts of the hull and riders under the box.
- The local player's passengers do not block its predicted movement, which is provisional because
  the native collision rule is unverified (incomplete).
- Deviation: vanilla drops a passenger link whose actor is missing at its tick and relies on
  spawn-embedded links; Cinnabar keeps it until either actor is removed, so a server that never
  re-links still seats the rider.
- Client-side dismount placement gaps: passing through the vehicle just left is unverified, since
  vanilla's overlap handling in its swept collision could not be read; the still-vehicle motion
  threshold is unverified; each block counts as one box around its collision shapes; blocks vanilla
  exempts by flag or state other than scaffolding are not exempted; legacy worlds' older exit
  patterns and activator-rail ejection are not implemented; until the server's unlink arrives, the
  HUD, inventory, item use and mining speed still treat the player as mounted.
- [Rider seats](docs/reference/rider-seat-origins.md): live bench camera/body alignment and special
  passenger families remain unqualified.

Corrections and server authority:

- Animation-only flags must remain separate from gameplay and correction authority.
- Block-climber flags, custom collision definitions, transition-tick packet ordering, live-server
  evidence for server-driven gameplay pose, item-use and Riptide adoption, and broader live-server
  qualification remain incomplete.
- Snapped corrections and teleports keep the local input tick when the server stamp is unretained or
  ahead; acceptance on servers that stamp their own clock is outstanding.
- Eased local moves: travel ordering, using collision-origin availability as terrain residency, the
  grounded interpolation adjustment, correction-path handling for mounted targets, broader
  exact-version confirmation and live acceptance remain incomplete.
- Server item-use flags start and stop local use. Whether vanilla slows the tick on which an item
  without a held use completes is unverified. Two further stack properties, including charged-item
  state, remain unmapped in the retained item data used for release validation.
- The tick on which a Riptide mob strike lands is unverified: a local dedicated server bounced the
  player about two ticks after the client did.
- Live-server pickup, remote-player stance and remote movement acceptance remains outstanding.
- Camera aim-policy reports and session-scoped camera registries are implemented. Which camera wins
  when an inherited first-person preset competes with the base camera is unverified. Complete camera
  activation acceptance remains open.

See [gameplay/session ownership](docs/architecture/gameplay-session.md), [effective movement
speed](docs/reference/effective-movement-speed.md) and [camera behavior](docs/reference/camera.md).

## Phase 4 — Entities and equipment

Implemented: [actor rigs, Molang, controllers, attachables and pose
evaluation](crates/actor-animation/src/lib.rs), with [client
presentation](crates/client-presentation/src/lib.rs) and [rendering](crates/render/src/lib.rs). The
open gates require complete behavioral and rendered qualification, not initial implementation of
those systems.

Crowds and mobs:

- Bodies are admitted nearest first within texture and instance budgets, dropping whole far actors
  on overflow. Hardware crowd captures and full temporal/visual qualification remain open, as does
  matched overlapping-player visual qualification. Rendered and live performance qualification of
  body composition remains open.
- Snow golems: matched [arm geometry](docs/reference/snow-golem-rendering.md), turning, lighting and
  depth qualification remains open.
- Ocelots: contributor captures confirm the sitting pose; moving-state visual qualification remains
  open.
- [Villager and NPC spawn-egg icons](docs/reference/retail-villager-eggs.md) are implemented;
  gameplay comparisons confirm the legacy trader artwork and visible server-announced NPC egg.

Equipment and attachables:

- Armor trims: an icon's own `icon_trim` mask (an item atlas key) is not resolved, so such icons
  stay plain, and icon palettes outside `textures/trims/` are not retained by the pack catalog. Full
  native trim visual qualification remains incomplete.
- Multi-pass body equipment and matched native visual qualification remain incomplete.
- Baby armor: the exact native baby selection rule, how native pack layers order several definitions
  of one item, and native visual qualification remain unverified.
- Block headgear: scale, vertical placement and held pumpkin orientation still need native visual
  qualification; player previews other than inventory and HUD remain incomplete.
- Villager profession layers: the pinned brim provisionally uses the sibling zombie model's bind;
  its native villager default remains unverified. Matched native captures, masked-material MSAA edge
  qualification, single-texture masked material parity and independent server-pack sampler overrides
  remain incomplete.
- Texture-only spears and tridents draw as native item sprites in both animation styles; that choice
  is unverified against native.
- Script-based helmet inference is provisional and recognizes specific head/hand branch names.
  General slot inference and rendered qualification remain incomplete. Armor that names a slot other
  than the one it is placed in stays hidden, which is unverified against native.
- Confirmed gap: the UI player preview paints worn attachables onto armor boxes instead of drawing
  their own models.
- Confirmed incomplete: a pack's attachable art is decoded at join. Native queues each texture when
  it is first requested, and no native count limit has been found. Decoded art past Cinnabar's 1 GiB
  per-pack ceiling is counted, logged and left out until deferred loading exists.
- Native's animation schema skips only an unmatched member; matching that for members other than
  timeline keys is incomplete.
- Render controllers draw every passing controller's model. Incomplete: when only non-body models
  pass, the player still draws its skin body, while native draws no default body; a player's body
  layer draws before controller models listed ahead of it, which differs from native list order
  where a blended model overlaps the body; other entities choose their primary rig controller at
  compilation; the UI paperdoll and first-person hand draw only the body; how native substitutes a
  skin's model for controllers other than the body is unverified; and version-matched in-game
  acceptance is missing.

- [ ] `P4.3-RIGS` — Close bounded asset admission, Molang/controllers, protocol-driven poses,
  skeletal rendering and distinct tick/frame interpolation with native evidence.
  - Full rig history, and full rendered and hardware qualification of animation publication, remain
    open. [Three animation tiers](crates/actor-animation/src/render_frame/schedule/lod.rs) sample
    distant and crowded actors less often. Fixed ticks still evaluate every animated rig, and the
    optional Java pose path is not paced. The visual cadence and frame time of a live crowded lobby
    remain unverified.
  - `poly_mesh`: the rig's vertex capacity skips a mesh that would pass it, and no native limit was
    found in parse or compile, so that capacity remains unverified parity work. The quad split
    diagonal and any native tessellator limit are unverified; so is the native behaviour on 1.26.60
    and later, read only on 26.30 and 1.26.50.26.
  - Duplicate definitions with identical inheritance or content resolve as one; conflicting
    animation definitions keep drawable geometry in a rest-pose fallback. Turtle animation (its two
    `move` controllers differ) and duplicate-definition precedence remain incomplete, because native
    file load order is unverified; the fallback does not establish native animation behavior.
  - Local leg cycles: Linux captures cover third-person running jumps in both modes; other platforms
    and matched native qualification remain open.
  - Missing animation roots and unsupported root weights no longer disable other clips. Native
    error-handling parity and confirmation against the reported server pack remain incomplete; no
    live replay was performed.
  - Shulkers: attach-position snapping, peek-dependent collision bounds and a rendered comparison
    against the vanilla client remain incomplete.
  - Rendered qualification of server-modified skins, including standard 64-pixel appearances,
    remains incomplete.
  - The graphics-mode, pack-setting and bone-orientation queries are admitted but read their idle
    zero: there are no pack settings or bone transform readback yet. Loop-heavy scripts, rigs
    exceeding the shared world budget and hardware frame-work acceptance remain incomplete. The
    large-script per-actor allowance has not been verified against version-matched Bedrock behavior.
  - Classic and slim skins derive from the fetched pack's custom geometry. The slim left leg drops
    the fetched copy's mirror; public copies disagree on this flag, and the target version's own
    `skin_packs/vanilla/geometry.json` is unverified.
  - Matched post-change in-game qualification of received skin transparency remains open.
  - Endermen's carried block: its hurt overlay, per-layer material, tint and invisible-carrier
    behavior are unverified. Snow golem pumpkins: hurt overlay, invisible-carrier behavior and which
    part they read under a controller's alternate geometry are unverified.
  - Minecart display blocks: their three-quarter block scale and pixel-offset placement are
    provisional; exact native transforms, directional default states, overlays, invisibility and
    slope/curve alignment remain incomplete.
  - The iron golem and mooshroom additional-rendering layers remain unaudited.
- [ ] `P4.4-LIVE-ACTOR` — Close spawn, movement, rotation and teleport ground-contact acceptance,
  including correct player-origin conversion and frame interpolation. Keep visual eye height and the
  protocol movement offset as separate owned facts.
  - Minecarts: native client qualification of scaled/custom carts and slope/curve motion remains
    incomplete.
  - Specialized projectile and vehicle movement, other remote-player packet modes, stance and riding
    update timing, partially loaded terrain, and matched packet-stream replay acceptance remain
    incomplete.
  - Player death visibility: original Zeqa acceptance remains open.
- [ ] `P4.5-ITEM-ACTIONS` — Close held items, actions, dropped items and viewmodel behavior,
  including remote/local playback and session lifecycle.
  - Server-defined flat items: retail items flagged component based still take the retail path (same
    rest pose, different swing), the options-gated view bob and use animations other than eating and
    drinking are not applied to offset items, the inventory player preview ignores declared tables,
    and winding under negative scales is unverified. Field-by-field defaults for a partial
    component, and how a string value arrives over the network, are inferred from the component
    loader rather than observed on a vanilla client.
  - Shields: custom model-part trees, glint shading, third-person shield idle poses, blocked-hit
    feedback and broader visual acceptance remain incomplete.
  - Dropped items: spike icon faces, other drop classes, native poses and transforms, lighting,
    tint, animation and per-stack model state remain incomplete.
  - Lecterns: held pose comparisons remain incomplete. Held heads: native hand pose, scale,
    inventory preview, inventory fitting, camera, sizing, mob poses and resource-pack geometry
    acceptance remain incomplete. Copper golem statues: stack poses, eye lighting and native hand
    transforms remain incomplete.
  - Maps: moving-camera map-wall qualification, overflow beyond the atlas texture-side budget,
    native pixel comparisons, custom-paper transparency, narrow-aspect placement, decorations,
    explorer overlays, nondefault inventory icon variants and third-person map presentation remain
    incomplete.
- [ ] Close pickup sound and copied-item flight across immediate server removal with a
  version-matched rendered comparison.
- [ ] Close custom block-item texture resolution, non-cube shapes, tinting, animation and matched
  inventory/held-item presentation. Remaining special shapes and animation still need matched
  comparisons.
  - Framed items: native's shape-specific framed scales and turns and data-driven block display
    transforms remain incomplete.
  - Custom block stacks resolve through the `block_id` StartGame declares when the item registry
    omits the block's item; a later mid-session registry drops those derived items, and whether that
    matches native behavior is unverified. The held rotation of versioned full-block geometry is
    inferred from the placed geometry rather than a native carried-block comparison.
  - Custom blocks with server placing handlers are left to the server's updates. Matched native
    packet and rendered comparisons remain incomplete.
  - A held repeat that fails locally sends at most one use per clicked block and face per tick;
    native's per-target count of failed held uses remains incomplete and unverified.
  - Whether native grants build intention to custom stairs, slabs or other partial shapes remains
    incomplete and unverified, so they keep following the aim ray.
  - A held block state with no prepared art, such as a turned log or a facing stairs, holds its
    item's base block, which remains an incomplete approximation of native's exact state.
  - Cache-pressure captures, frame pose comparisons and matched shaped and special-model comparisons
    remain incomplete.
  - Dropped eyeblossoms and pitcher plants remain incomplete. Dried ghast tentacles draw with body
    art when held or dropped, because the shared block item sheet has six tiles. Small-dripleaf
    bitmap bounds still clip the overhanging left leaf tip.
  - Decoding legacy states without a retained block remains incomplete. Broader animated item
    acceptance remains open.
  - Rendered acceptance remains open for held stairs, slabs, carpets, trapdoors, buttons, pressure
    plates, fences, walls, fence gates and glass panes, and for animated carried materials.
  - Broader held lighting and shape acceptance, rendered large-catalog acceptance, shared cube
    silhouette and texture-coordinate acceptance, and rendered acceptance of the pack's diagnostic
    artwork fallbacks remain incomplete. Decorated pot pose and tint acceptance and broader GUI
    coverage acceptance remain open.
  - The hotbar catalog comparison still has open shape, artwork and item-variant differences;
    animated dials and glint also require phase-matched acceptance. Partial emissive faces and
    emissive-cube census entries marked incomplete still need acceptance.
- [ ] Inherit every base-game image that server `item_texture.json` entries name without shipping
  it. Session icons fall back to the world carrier's terrain layer only when that layer is an exact
  copy of the source image: an untinted image of exactly one 16x16 tile. Larger and animated block
  images, carried-only textures such as `textures/blocks/barrier` and the `*_carried` leaves, and UI
  images still draw no icon; they need base images kept at source resolution by path.
- [ ] Draw an inventory icon for structure voids, the remaining pinned registry item without one.
  Copper golem statue item pose metadata remains incomplete. Variant indices of 1.26.50 legacy icon
  rows (poplar boats, cushions) follow the atlas order but are not confirmed against that client.
  Registry blocks without a named item (nether reactor core, double slabs, wall signs) draw their
  implicit block item from the first canonical state; vanilla uses the block's default state, which
  is not yet compared per block.

Cosmetics:

- Cloth: self-collision, world collision, allocation-free fabric and preview particles, GPU
  animation playback and hardware performance qualification remain open.
- Ground-following pets: broader terrain acceptance, swimming, flight, animation-triggered effects
  and performance qualification remain open.
- Ground effects: exact foot-pose timing and broader terrain and remote runtime acceptance remain
  incomplete.
- Paid selections use session ownership from the API database; production rollout qualification
  remains open.
- Paper-doll emitters: catalog-wide, in-world interaction and performance qualification remains
  open.

Name tags:

- Player tags use Java's standing height, with live height while swimming, crawling or gliding.
  Actor scale does not scale vanilla's 0.7-block clearance above the box.
- In-world visual and matched rendered-frame qualification of placement, budgets, colour composition
  and depth testing remains open.
- Background opacity: Windows headless checks at 1280×720 and scale 1 cover 0%, 25% and 100% output,
  slider input, settings re-entry and persistence; other platforms and display scales remain
  unverified.

Particles and actor events:

- Lingering clouds and legacy LevelEvent selectors are implemented. Legacy emission, matched
  rendered-frame qualification, matched post-change dust-trail and spell-rainbow frames, and broader
  particle visual qualification remain open.
- [Particle materials](docs/reference/particle-materials.md): matched redstone-ring/trail and
  white-cloud frames remain open.
- Feed crumbs: matched native captures of animal-feed crumbs and of remote drinking remain open.
- Actor event 60 after a baby is fed draws the crop-growth effect. This is provisional and
  incomplete: the effect choice rests on pmmp's protocol description, and the native effect, origin,
  count and any repetition still need a version-matched vanilla client capture. BDS sends no event
  76 when a fed or event-driven baby grows up, so that event still draws nothing.

Actor materials:

- Generated declaration states cover the pinned entity material vocabulary except cushion, which
  retains provisional rounding until its declaration is available. These states are provisional
  (older declaration, current behaviour unverified); current shader and rendered-frame qualification
  remain open. The collar dye weights that emissive masks and the `cat` material carry remain
  unverified.
- Frames with Equal-depth actor overlays keep actors on native rendering. Applying the generated
  states of paired dissolve materials to held and worn presentations remains incomplete.
- Per-bone selector admission and in-world qualification remain incomplete. The samples omit the
  iron golem's body controller; it is completed from the pack's default controller until a pinned
  pack defines it.

Item-use presentation:

- Tridents: the loyalty rope's native material, a pack-renamed `loyalty_rope` texture, the native
  trident material and light sample point, pole-only bone selection and abstract-arrow motion
  seeding remain incomplete.
- Brushes: the 200-tick use duration is observed on BDS 1.26.61.1; its native registration is
  unverified. The native first-person brush sweep (its translations, tilt, time divisor and angle
  offset are unread) and a server-flag start of a brush taking its use duration remain incomplete.
- The native `variable.is_holding_spyglass` and `variable.is_tooting_goat_horn` flags remain
  incomplete; their items' use-animation registration is unread.

Remaining qualification includes attachables and custom item models, action/use timing, projectile
interpolation and shake, sleep/mount poses, name tags (including over oversized server cosmetics),
capes, shadows, particles and equipment materials. Preserve existing accepted Java
animation/cape/name-tag and combat-visual deviations described in [AGENTS.md](AGENTS.md).

See [actor animation clocks](docs/reference/actor-animation-clocks.md), [projectile
rendering](docs/projectile-rendering.md) and [presentation
ownership](docs/architecture/client-presentation.md).

## Phase 5 — Interaction, inventory and UI

Implemented: [chat, HUD and scoreboard state](crates/ui/src/lib.rs), [UI runtime and server
forms](crates/client-ui/src/ui_runtime.rs), [inventory prediction and
crafting](crates/inventory/src/lib.rs), and [menus and settings](crates/client-shell/src/menu.rs).
The boxes track full acceptance across these existing features; they are not a list of missing
screens or systems.

Inventory sessions:

- Entity-backed storage closes beyond 11.5 blocks from its actor; live testing confirmed the Hive
  shop behavior on Windows. The interaction association, native distance, tick timing and
  missing-entity behavior remain unverified and do not close the inventory parity gate.
- Virtual containers: native close-handshake causes, duplicate-session handling and live server
  qualification remain unverified and do not close the inventory parity gate.
- Multi-action requests: a pinned Gophertunnel wire check covers partial moves only. Gather wire
  evidence and live shift-move, gather and follow-up drop qualification remain incomplete.
- A version-matched retail equip packet comparison for built-in armor remains unverified.

Chat and HUD text:

- Managed Chat: signature verification, room visibility, matched filter behavior, signing outbound
  chat on a managed session, and dropping legacy Text chat there as vanilla does, remain incomplete;
  sending still uses authored Text packets.
- Version-matched native scroll acceptance for open chat remains unverified.
- Popups: the `ItemText` HUD element gate, the native popup background, matched native popup
  lifetime, selected-item precedence and simultaneous HUD-frame qualification remain incomplete.
- Action-bar and tip-text inputs stay until an explicit clear so server controls without fade
  animations keep their text. HUD binding state across a mid-session pack reload has no matched
  retail comparison. Matched native controller timing and rendered server HUD qualification remain
  incomplete.
- OS Alt-Tab acceptance of mouse recapture on macOS, Windows and Linux remains incomplete.

- [ ] `P5.1-UI` — Close pack-driven UI, bounded text/draw work, formatting, scaling, safe areas,
  focus/navigation and keyboard/mouse/controller/touch acceptance. Prove stable retained resources
  and correct supported DPI/aspect behavior.
  - Broader text acceptance remains open, as do broader matched native frames for [sliced
    backgrounds](docs/reference/ui-sprite-seams.md). In-game comparisons confirm the HUD slice seam
    is gone and oversized bitmap glyphs keep icon size, baselines and background height.
  - Glyph sheets: vanilla draws exact sixteenths of an uneven sheet, so drawn cells can shift by
    less than the leftover pixels; matching that sampling and a native comparison remain incomplete.
  - Glyph limits, logged and incomplete parity: a frame needing more glyphs than two 1024² atlases
    hold leaves some out; cells past two 4096² source pages, or over 1022 pixels, are left out; each
    bitmap font keeps at most 64 MiB of cropped RGBA pixels and loses every later cell; files are
    capped at 16 MiB. In browsers one large sheet, or the final packing, is a single uninterrupted
    step, and the font merge at install stays on the main thread. `join_part_timing` with real
    server packs, compiled test results, frame captures, phone and browser memory, a matched native
    width and placement comparison, and loading-completion timing against retail Bedrock remain
    unverified.
  - Closed-inventory preparation: browser preparation and hardware warmup and first-open
    qualification remain incomplete.
  - Retail comparisons remain unverified for multi-pack UI document stacks, `$var` expansion in
    child control keys, extreme item counts, resized Aseprite flip-books and render-gated animations
    with slow-loading artwork.
  - Menus: full visual and hardware frame-work acceptance remains open.
  - Play tabs: stopping at the first and last tab is unverified against native, and the bumper hint
    always reads LB / RB rather than the connected controller's own glyph.
  - Mod panels: hardware acceptance of packet reactors and hardware frame-work acceptance of card
    grids remain open.
  - Menu Cancel is remappable and defaults to mouse Back. Vanilla unassigns duplicates from every
    row in the layout on both remap and row reset, while Cinnabar's other rows can still share a
    control or refuse the reset. Vanilla's handling of a keyboard Menu Cancel inside text boxes is
    unverified, and cross-platform device acceptance remains incomplete.
  - Controller Start pauses and resumes. Physical controller acceptance and vanilla's handling of a
    rebound Start are unverified.
  - Screen input goes to the scene on top when the frame began. Where the reference client's stack
    update falls among a frame's input is unverified, so the closing-frame fence is Cinnabar's
    choice. Launcher menu input, mod panels, consent and modal input still use their own checks
    because they aren't routed through the scene owner yet. Touch and gamepad device acceptance of
    the owner remains incomplete, as does per-press ordering of modifier changes within a frame: an
    Alt release followed by Ctrl+V within one frame types `v` instead of pasting.
  - Open forms resolve again when the last-used device changes, while the reference client appears
    to choose the `$` variables only when it creates or reloads a screen; the retail comparison is
    unverified. `$pocket_screen` stays false because there is no UI profile option, gamepad presses
    still reach form button mappings as keyboard input, and the gameplay router can report a
    connected but idle gamepad while a screen is open.
  - Text limits: Bedrock's NPC text component limit and rawtext depth limit (16 here) are
    unverified, as are the per-form expansion budget (`MAX_FORM_TEXT_EXPANSION_BYTES`) and label
    layout bounds (`MAX_LAYOUT_TEXT_BYTES`, `MAX_WRAP_LINES`). Extreme structured-text and live
    rendered-form acceptance remain open.
  - Tiled images: large collection admission and hardware frame-work acceptance remain incomplete.
  - Large server images use 32 slots up to 512 pixels and 4 up to 1,024. Vanilla loads each image as
    its own texture, so these bounds are incomplete parity work: a fifth 1,024-pixel image shrinks
    to 512 pixels, large images past the 36 slots shrink to a 256-pixel copy, images with no slot or
    page left are counted, logged and not drawn, and original-image sheets stay resident until the
    pack changes. Slot memory and upload cost on phones and in the browser are calculated, not
    measured, and the comparison with retail is unverified.
- [ ] `P5.2-HUD` — Close received text, titles, actionbar, toasts, survival/status HUD and lifecycle
  behavior without leaking UI-owned input into movement.
  - Locator bar: distance-dependent icons, legacy color selection, tracked-actor fallback behavior,
    XP/anvil/enchanting timing and exact projection remain provisional and incomplete pending
    native-reference and rendered-frame acceptance; they do not close this gate.
  - Vignette: its ambient light reads the sky light at the camera, where vanilla averages the drawn
    chunks that sky light reaches; it fills its control, where vanilla fills the screen; and what
    advances vanilla's sleep value is unverified. These and the retail visual comparison remain
    incomplete.
  - [Toast audio](docs/reference/toast-audio.md): native sound timing and matched live achievement
    notification acceptance remain incomplete.
  - Input tokens and emoticons: Cinnabar lists only the 16 Xbox and 3 mouse emoticons and draws them
    with original art beneath pack glyph pages. The code points follow community documentation and
    are unverified against the game's list, as is whether vanilla's named fonts fall back to pack
    glyphs. Other vanilla emoticons, a pack's own `font/emoticons.json` (its code-point key is
    unverified), left-stick direction tokens, the light-variant tokens, touch icons (touch still
    names the keyboard bindings with text) and the vanilla key-name table are not implemented.
  - `font_type: "smooth"` labels use the Noto Sans carrier (`make font-smooth-assets`). Sizing has
    no matched native capture yet, so live acceptance remains open.
  - Paper dolls: sizing the GUI model atlas from its content within the device's texture-layer and
    byte limits remains incomplete; on overflow cubes keep thumbnails, held items their sprites, and
    the doll omits flames or an unplaced armor texture. Other entity material modes and
    menu-controller layer acceptance remain open.
  - A screen's live player renderer replaces the head's orientation rather than re-evaluating the
    actor with native's overwritten rotations, so Molang that reads the look rotation still sees the
    world's; that remains incomplete. Rendered and hardware acceptance of its second palette, and
    broader HUD and hardware frame-work acceptance, remain open.
  - Mob effect screen: native touch hit-area and toast precedence qualification, the opening guard's
    unidentified player check, close-button hover, list scrolling and target-device acceptance
    remain incomplete.
- [ ] `P5.3-CHAT` — Close history/autocomplete, formatting, bounded UTF-8 editing, clipboard,
  submission prefixes, command editing, rate limits and session/FIFO routing. Verify third-party
  receive/send and disconnect behavior. Bedrock Chat Input rests completions on the input bar
  through a built-in pack override. The native grid rule that does this in vanilla's full-height
  `chat.auto_complete_panel` is unidentified, so server-restyled chat screens still list completions
  from the top, and vanilla's `...` row for a truncated list is not drawn.
- [ ] `P5.4-SCOREBOARD` — Close objective/score and boss-bar create/update/remove, ordering, display
  positions, styles and stacking alongside titles/actionbar. Only packs that author a `scoreboard`
  control restyle the sidebar; a pack HUD that reuses the row templates without authoring that
  namespace still gets Java rows, and a side-by-side retail comparison of pack-restyled sidebars
  remains unverified.
- [ ] `P5.5-INTERACTION-COMBAT-INVENTORY` — Close targeting, mining/cracks, placement/use, combat,
  hotbar selection, stack/network-ID reconciliation and container/crafting prediction,
  acknowledgements, rollback and stale-session behavior.
  - Custom block mining: complex Molang conditions, item-tag scripts and live acceptance remain
    incomplete.
  - `minecraft:digger` speeds: native block tags other than the pickaxe, axe, shovel and hoe
    destructible tags are not carried yet. Unknown native tags and unsupported queries fall back to
    hand mining. The decoder's 256-tag and 256-byte tag limits are implementation bounds; removing
    them remains incomplete parity work. Complex legacy aliases, full native tags and general Molang
    remain incomplete.
  - Item registries: which components win when one identifier repeats with different non-empty
    components is unverified (the later entry is kept), and an identifier repeated under a second ID
    still keeps both IDs.
  - Sword/shears speed rules, effective item durability and live mining acceptance remain
    incomplete.
  - Server-requested swings: unknown-source parsing, matched live ordering, transport-batch
    acceptance and effect modifiers on authored item swing durations remain incomplete.
  - Crafting: matched native smithing-trim request timing, patterned shield rendering, matched
    input/packet timing and broader workstation, crafting and container acceptance remain
    incomplete. Repair recipes still craft nothing locally for undamaged pairs, enchanted or named
    copies, copies differing in metadata and items declaring `minecraft:repairable`, and the
    predicted result shows no durability bar; matched native behavior for these remains incomplete.
  - Transfers exceeding the wire action budget still need deferred multi-batch handling; matched
    transfer timing and broad custom-container acceptance remain incomplete.
  - Actor picks: advancing remote actors on elapsed time during local pauses is provisional. Parity
    across pauses and resumption, the matched retail comparison of attack-range boundary bands, and
    matched server-box packet acceptance remain incomplete.
  - Attacks: servers can start and end item cooldowns, without a matched retail comparison.
    Incomplete: vanilla reports a held touch miss. Refused interaction admission and comparative
    combat animation/audio latency acceptance remain incomplete.
  - Trading: automatic ingredient filling, trader experience, restock and demand-price transitions,
    classic preview rich tooltips, and full item/container acceptance across trading layouts remain
    incomplete.
  - Tooltips: equipment stats lack native captures confirming line order, colour and the knockback
    resistance unit, and native acceptance for each equipment family. Shulker box contents under a
    numeric ID, or under a retired name missing from the client's alias table, are left out as
    unknown, the selected-item label does not list contents yet, and a matched retail tooltip
    capture is still missing. JSON text-object lore is shown raw, and lore keeps the existing
    32-line cap.
  - Actor-backed storage: the 1,024-cell bound is not a verified native limit. A server's handling
    of stack requests and responses for cells above 255, which carry only the low byte, is
    unobserved. An auto-place press sends a take, whose equivalence to native's request and
    per-frame cost at 1,024 cells remain unverified.
  - Pack radio tabs over storage cells: a member with neither a forced nor a named-collection index
    stays a cell click, where native checks its own component, and a group that reappears shows its
    default for one frame. Native holds this state per component, and moving to that closes both
    gaps.
  - Actor use: actors with a native interaction override or component, modified items, missing
    behavior sources and unresolved filters, ride, trade, container, leash, balloon, sit and trust
    callbacks retain conservative handling. Game-rule and property filters, item-tag conditions,
    dynamic group activation, ride eligibility metadata, leash/balloon state and matched in-world
    interaction acceptance remain incomplete.
  - Adventure and Creative edit rules: Immutable-world off, border blocks, the refusal effect at the
    block centre, the destroy check's pre-scan block bypass, scanning past unloaded cells and live
    mining acceptance remain incomplete.
  - `minecraft:shooter` items with ammunition entries or `charge_on_draw` remain incomplete. A zero
    use duration on food or drink takes the standard 32-tick consume time, as Hive's custom potions
    need; native handling remains unverified.
  - Fishing: the bite's client-side downward hook impulse is not applied, because hooks follow
    server movement without client motion; in-world comparison with a native capture remains
    incomplete. Replacement-art line tips, custom attachables and exact cast/retrieve cadence remain
    incomplete.
  - Planting: matched native and after-fix in-world planting/eating captures remain outstanding.
    Solid-surface planting on undeclared blocks and legacy block-name aliases such as `grass` remain
    incomplete.
  - Furnaces: broader custom-fuel and matched server acceptance remain incomplete.
- [ ] `P5.6-FORMS` — Close modal/menu/custom form navigation, validation, cancellation and
  responses, including server-pack definitions, structured text, custom controls, scaling and
  image/layout behavior against matched native views.
  - Animated layout: size and offset animations drive layout in server forms, the HUD, its crosshair
    overlay and toasts. Anchored offsets, widget- and pointer-owned controls and everything under
    them stay on the paint path; their layout composition remains incomplete. Containers, chat,
    menus and mod surfaces still animate size and offset at paint; containers and other generic
    screens are next, once measured. Space freed by `destroy_at_end` is not yet given back to its
    stack. `%cm`/`%sm` and keyword endpoints, complex child/sibling dependencies and native-view
    acceptance remain unverified; no retail capture of the event, loop or render-wait cases, or of
    an animated server HUD or toast, has been made, and neither have matching Cinnabar captures.
  - The `grow_*` and `settled_scroll` cases of the `server_form_edits` benchmark have not been run,
    and animated HUD ticks have no benchmark yet, so performance acceptance remains open. While a
    fitting scroll view hides its bar, a frame still places the whole form.
  - Answered forms keep their surface for an explicitly provisional 250 ms handoff grace.
    Version-matched native timing and visual acceptance remain open.
  - Custom form control locks: device acceptance remains open. Embedding server settings controls
    within the settings panel instead of a separate form remains incomplete.
  - NPC dialogue: fallback text is read once when the screen opens rather than following later actor
    data updates, and a dialogue for an unknown or non-NPC actor still opens instead of being
    ignored. Actor portraits, matched acceptance for larger action lists and touch/console behavior
    remain incomplete.
  - Cyclers, page indicators and tooltip triggers have no matched retail capture yet. An on-screen
    button's `global`-scope press reaches only cyclers; vanilla feeds it back to every control.
  - Command blocks: the minecart command block editor, command autocomplete, the paste button
    (Ctrl+V pastes), Ctrl+A selecting its text, the profanity filter on shown text, the
    unicode-to-ASCII command input map, moving focus to the box on maximize and the gamepad-only
    close-button layout remain incomplete. Whether the native clipboard route adds a limit below the
    edit box's capacity was not read.
  - Data-driven UI stores are provisional and incomplete: the variable naming, index spelling,
    stale-counter rule and removal scope are unverified against the 1.26.70 client, and a removal
    naming a prefix, such as a whole screen instance, is rejected. Panel geometry, Escape closing,
    message-box layout, images, gamepad and touch input, pack-defined DDUI screens and reloads
    remain incomplete; a matched native capture remains open.
  - URL images: UI-atlas residency and replacement invalidation remain follow-up work; image
    admission and download-deadline parity remain incomplete.
- [ ] `P5.7-PARITY-PERF` — Qualify combined chat, scoreboard, boss bars, inventory and forms at
  supported scales/aspects and devices, with bounded memory and stable frame work.
  - Recipe-book record and memory limits remain provisional pending comparison with matching Bedrock
    builds.
  - Container changes splice unchanged controls from the last layout; a screen whose scroll content
    fits still lays out in full on each change, and hardware frame captures of drag splits remain
    open.
  - A retail comparison of reopened panels, and first-open and repeated-open hardware timing and
    combined-screen acceptance, remain open.
- [ ] `P5.8-SETTINGS` — Close menu, control, video and persistence acceptance. Desktop wiring alone
  does not establish native parity; language-specific scale dialogs, safe-zone handling,
  service-controlled spacing and touch/console behavior remain open.
  - An interrupted fullscreen entry resets only fullscreen on the next launch. X11 reports the
    request before the window manager applies it, so its settle confirmation is incomplete; native
    compositor failure acceptance remains open.
  - Storage: localized pack names use the English pack fallback. Live Windows input and matched
    native storage acceptance remain incomplete.
  - Video tabs, settings search, favorites and individual resets: desktop live input acceptance
    remains open.
  - Social → Chat: full live mention acceptance and live input acceptance remain incomplete. Emote
    filtering and narration remain unavailable and store preferences only. Font size 5–20/default 10
    and spacing 0–100/default 0 remain provisional host ranges, without confirmed native defaults.
  - Social → Discord: live Discord desktop acceptance and native settings parity remain incomplete.

The inherited interaction acceptance scope also includes full item identity and use phases,
replacement/deferred releases, mounted inventory, sign filtering/length/structured text, native
emote admission/cancellation/timing, overlapping dimension/respawn loading screens, and
server-authored chat hover/input behavior. Respawn and dimension-change regression coverage does not
close live server, loading-screen or other-device acceptance. Keep native input state independent of
custom emote playback and presentation-only changes.

Live acceptance of chat name clicks, inventory opening, typing and history together remains open.

Ordered desktop interactions still need live input and overload-timing acceptance, global
camera-sampling qualification, other input modes and device-specific chords. Incomplete for block
picks: exact 1.26.50 confirmation, the touch-option input remap and live client/server reach
captures. The bounded burst/neutrality recovery policy remains provisional. Per-frame admission
regressions do not close the surrounding input, movement or interaction gates.

Hotbar changes coalesce into the next tick's equipment announcement. Same-frame hand actions still
announce their selection first; matching their complete native packet order remains incomplete. A
press during an accepted item release still expires, which is a confirmed gap. A queued attack press
takes the newer slot; native's order for that case and its mouse-wheel path are unverified.

### Held block placement

Held placement buffers frame picks, stored-intercept repeats and same-tick retries as described in
the [held-placement reference](docs/reference/held-block-placement.md); preserve that document's
explicit incomplete scope. A headless local-server bridge comparison reproduces the old fall and
keeps the fixed player supported; live native-client and wider placement acceptance remain open.

- Boat and raft use takes the liquid hit unless a block with a verified local use is hit first.
  Incomplete: other uses that depend on the held item or block state, such as a cauldron or dry
  ground seen through water by a boat, still go to the liquid. Native also predicts a successful
  boat use.
- Direction/face/intercept retention, repeat timing and reset behavior across slot/item changes,
  unavailable selection and deferred presses still need confirmation.
- Empty hands and hoes or pickaxes send due crop attempts even when local use fails. Other
  unpredicted item-specific uses remain suspended to preserve success timing. Bucket repeat
  eligibility and prediction of item-specific uses on blocks remain incomplete.

See [inventory ownership](docs/architecture/inventory.md), [launcher/UI
ownership](docs/architecture/launcher-ui.md), [OreUI](docs/oreui.md) and [desktop settings
evidence](docs/evidence/desktop-video-settings.md).

## Phase 6 — Online product surface

Online services are implemented. Complete acceptance still covers authenticated
server/Realm/friend-world joins, transfers, reconnect/disconnect, account switching, presence,
invites and required-pack failures. Preserve transport/session identity and keep actual account
details out of captures and reports published with PRs.

NetherNet:

- If ICE fails while a signed-in addressed join sets up NetherNet, the join tries RakNet once at the
  same address. Parity and live acceptance of this recovery remain unverified.
- Joins gather ICE candidates through the account's relay config STUN URL, as vanilla does. A
  refused relay request, or one past the 10 s implementation bound, leaves the join on local
  candidates; that bound is unverified.
- Confirmed gap: Cinnabar drops the relay config's TURN URL and never relays a join, although it
  builds the `lunar-bedrock/turn/v6` fork, whose 300 Try Alternate handling is unverified against
  live Xbox TURN allocation; vanilla can relay when no direct path exists. Realm, friend and raw
  NetherNet joins likewise keep only their signaling's STUN URLs. NAT and relay-only join acceptance
  remain open.
- The 5 MiB SCTP receive window comes from libwebrtc source and BDS's dcsctp build; the client
  binary's window is unverified.
- Host candidates: a STUN family that resolves the server but cannot reach it still holds the offer
  for pion's 5 s timeout. Confirmed gaps: deprecated IPv6 addresses are still gathered, and
  vanilla's cap on IPv6 networks per session is not applied because its configured value is
  unverified. A version-matched comparison against the host candidates a retail client offers is
  unverified, as are the Windows client's adapter rule and vanilla's server-reflexive gathering and
  offer timing.
- Displayed-frame and reference-hardware leave latency (`CINNABAR_LEAVE`), live server latency
  impact and the complete transfer acceptance matrix remain unqualified.

Realm membership: verified invitation codes, joined-Realm listing and Leave Realm are implemented.
The leave endpoint follows community references, not a native capture. Incomplete: live remote
acceptance and leave, pending-invitation acceptance, subscription creation, multiplayer permission
admission, service-specific errors, the native confirm popup's button labels, and OreUI placement
parity for Leave. This does not close the Realm management parity gate.

Server packs and featured servers:

- Fixed archive-count, compressed-byte, language-table and manifest-subpack quotas are gone;
  declared sizes, identity, digests and framing remain validated. Local imports, decompression,
  UI/text expansion, language memory and other admission limits still need version-matched
  verification. Pack JSON whose value tree could need more than 1 GiB is refused before parsing;
  that memory bound is an unverified limit.
- On protocol 2259, a signed-in headless client joined Lifeboat through its featured catalog target,
  completed pack negotiation and rendered its first world frame. Retail packet bodies and timing
  remain unverified.
- Complete featured-server, menu and gameplay acceptance remains open: large-pack preparation can be
  slow or fail, and sparse startup terrain can leave loading open. Complete pack-content acceptance,
  native runtime and device acceptance for larger subpack lists, explicit subscriber limits, and
  large-content live and performance acceptance remain open.
- The matching Gophertunnel transfer change for advertised pack identity and broader live acceptance
  remain incomplete.

Java Edition resource packs import through `java-resource-pack`, a Cinnabar feature without a
vanilla counterpart. Translation holds at most 1 GiB of pixels, an implementation bound rather than
a vanilla limit.

- Compass and clock strips under the Java item name in a Bedrock pack are a provisional
  approximation with no vanilla counterpart, so they close no parity gate.
- A fixture-gated test checks the name tables and flipbook list against the pinned sample pack, but
  no pinned Java source checks the Java side.
- Incomplete: dye-masked TGA targets (leather armour and items, firework charges), whose alpha
  encoding has no Java equivalent, Java animation metadata, models, block states, fonts, sounds,
  languages, entity and GUI textures beyond armour and the HUD, and OptiFine features other than the
  overworld sky are ignored. Import from Java launcher folders and live rendering acceptance with
  real Java packs remain open.

Cosmetics require live authenticated multi-account acceptance, catalog/motion envelope coverage,
supported slot/ownership enforcement, player-preview acceptance and hardware qualification. Payments
and moderation remain incomplete; rollout must respect API/client compatibility. Existing catalog
content is owned by the API repository.

## Phase 7 — Local worlds

All player local worlds use BDS, including Infinite and Flat terrain. Creation and import refuse
unsupported runtimes; there is no bundled Dragonfly fallback. Existing Dragonfly saves stay listed
with an explicit conversion-required error and no automatic file changes. Android export and
conversion remain unavailable. The checkout-only server, `cinnabarext`, Dragonfly extension example,
Experience runtime and `cinnabar-cxb` remain developer tools. Qualify creation, offline play,
reload, import, persistence and hosting/session teardown across supported platforms; the accepted
local-world scope does not establish full vanilla world-generation parity.

- World options persist through generated server properties, level data and live console commands.
  Console write success does not confirm the server applied the player mode; live acceptance and
  native settings parity remain incomplete. Pack and experiment configuration, hardcore, flat
  presets, Education Edition, operator status for a signed-out or offline-fallback host, the in-game
  Personal Game Mode and Multiplayer section, and live acceptance of every option on supported
  platforms remain incomplete.
- The offline Android join report still lacks a reproduced failure or session log; logging the cause
  does not close its acceptance gap.
- Confirmed gap: without a non-loopback network interface native BDS offers no NetherNet route, so
  offline play fails with an explanation instead of connecting. The Android translated runtime
  supplies a loopback route and passes two consecutive offline transport, signed-out login and spawn
  checks in an ordinary Android 15 emulator app sandbox.
- Player-data continuity between account-backed and local identities, offline acceptance in the full
  APK and physical-phone retesting remain open.
- Full APK and physical-phone lifecycle acceptance, battery cost, startup profiling and the
  ten-second join target remain open.

See [local worlds](docs/local-worlds.md).

## Phase 8 — Audio, polish and packaging

Qualify audio admission, spatial playback, music and lifecycle behavior on supported platforms.
Missing source music/ambience requires lawful local input or the documented fallback; do not bundle
game assets to fill gaps.

Audio:

- [Output recovery](docs/reference/audio-output-recovery.md) is confirmed on the affected ALSA
  machine; the initial backend failure cause remains unknown. The polling cadence and the
  three-second outage threshold are provisional. Native switch timing, live Bluetooth/platform
  acceptance, and live acceptance with a real unavailable output and the [troubleshooting
  guide](docs/audio-troubleshooting.md)'s per-distribution steps remain incomplete.
- Confirmed gaps in OreUI interface sound: the drawer open and close sounds, hardcore toggle sounds
  and the uneventful-navigation reject. A gamepad button aliased to a control and a held touch's
  release are unverified, and touch on a server list section sounds at once instead of after the
  resting delay. Audible capture of these clicks remains open.
- Whether jukebox records pass the 16-block start gate is unverified.
- [Overall audio admission budgets](docs/reference/audio-polyphony.md), native voice stealing and
  matched server-melody listening remain incomplete.
- Comparative combat sound latency, server-pack prewarming and physical output latency remain
  incomplete.
- Attack sounds: damage prediction counts the held item and its enchantments as zero, so Weakness II
  or stronger with a weapon is incomplete. Custom `minecraft:swing_sounds` overrides and critical
  hits on non-mob ordinary actors such as leash knots remain incomplete.
- Per-permutation block sound components and native qualification of the unnamed-block stone
  fallback remain incomplete.

Complete clean-install, first-run asset preparation, update/install recovery, startup and crash
diagnostics, packaging and platform acceptance. Required carriers must pass validation; retain only
the explicitly permitted diagnostic/optional fallbacks. Non-authoritative camera movement requires
developer-control or acceptance support; packaging builds reject `--freecam` and `--auto-fly`.

First run and updates:

- Packaged upgrade and rollback acceptance of source-pack reuse remains incomplete.
- Staged macOS and AppDir updates build carriers in the background; Windows MSI updates still
  prepare at launch. Packaged update acceptance and frame-time captures of a game running beside the
  background build remain incomplete.
- Writable AppImages and extracted AppDirs update with verified extraction and startup rollback.
  Packaged Linux update and rollback acceptance on a desktop remains incomplete, as does end-to-end
  acceptance of installing a retained manual download into an existing AppDir.
- Packaged channel-switch and downgrade acceptance on macOS, Linux and Windows remains incomplete.
- Raspberry Pi ARM64 AppImage: clean-install and displayed-frame acceptance across supported Pi
  models remain incomplete.
- Linux x86-64 Flatpak: clean-install, login, rendering, local-world, import, Discord integration
  and update acceptance inside the sandbox, and a stable-release Flathub submission remain
  incomplete.

Ownership gate: packaged launches need one passing proof source, a store install checked every
launch or a Microsoft account signed in through Cinnabar's own app (`CINNABAR_MSA_CLIENT_ID`), whose
pass lasts 30 days and is revoked only after two not-owned answers a day apart.

- The gate is on where a source exists: Windows, and Android devices with a usable Play, now; macOS
  and Linux once the client ID is set, which waits on Mojang approving Cinnabar's app; iOS needs an
  in-game gate, since its setup runs no first-run window.
- Windows: with both Gaming Services and the game missing, as AtlasOS can leave it, the store source
  is dropped and the client stays ungated until the account source exists. Its marker is a registry
  value anyone can set.
- Android: there is no account source yet, because the restored game activity cannot ask for a
  sign-in, so devices without a usable Google Play stay ungated. A probe that cannot read Play keeps
  the gate on and refuses as unverifiable. Amazon Appstore copies cannot pass until that signer is
  pinned. Before API 30 an `adb` install naming Play as its installer passes, and a Play install
  carried over from Android 10 fails until Play updates or reinstalls it.
- No release has qualified the account path against real accounts (owned, Game Pass, Java-only,
  child, non-owner), the Windows source against a current Store or Xbox app install, or the Android
  source on Play and sideloaded devices across API 26–35, with the setup screens at large font
  scales.

Graphics startup:

- Bootstrap windows initialize only the platform-preferred graphics API unless `WGPU_BACKEND`
  overrides it. Affected Intel driver and dual-GPU acceptance remain incomplete.
- Android Auto tries Vulkan before GLES 3.2. Startup, resume and terrain rendering on physical
  Android devices remain unverified. On a Xiaomi Pad 6, recheck that the depth-writing liquid
  pipeline compiles at startup and water renders in a world.
- Adreno GLES skips robust buffer access to avoid a driver link assertion, and the wgpu GLES backend
  emits no shader bounds checks, so an out-of-range buffer index in vertex pulling or a shader pack
  is undefined behavior rather than a robust read. Verify GLES startup and water and lava rendering
  on the device that reported it. Closing the app during its first load can keep Auto on GLES until
  the next update, and the EGL backend can panic after a failed swap or when another thread holds
  its context past 6 s.
- Opt-in Windows OpenGL remains unverified on hardware, both presentation and in-world rendering.
  [Linux OpenGL](https://github.com/cinnabar-mc/cinnabar/issues/3345) needs window surface recovery.
- Failed particle atlas tile updates retry with backoff; low-memory desktop GPU acceptance remains
  incomplete.
- Confirmed device loss persists the failed API for the next launch's fallback. Native Windows
  startup, update and crash-restart acceptance, including device-loss recovery on affected hardware,
  remains incomplete.

Launch feedback:

- Native launch latency and the first ten frames' hitch budgets still need hardware acceptance.
- Android first-run setup is confirmed by an emulator fixture with scripted setup reports; a
  clean-install run with real downloads on a phone remains pending. Interface and renderer
  preparation and the first frame still run while the UI thread waits on the game thread, and
  Android reports the app as not responding after 5 s. Moving them out of that wait, low-end-phone
  acceptance and broader device acceptance remain pending.
- Known setup issue: a setup activity waiting on the player at the consent or ownership prompt holds
  the process-wide setup lock, so a second setup activity opened in another task stays on its
  startup screen until the first is closed.

Input devices:

- Physical Xbox controller acceptance on macOS, including gameplay input, remains incomplete.
- Android: gameplay asks for pointer capture from both the mobile input plugin and the hybrid path,
  which remain to be merged into one requester along with removing the unreachable activity mouse
  forwarding. Device acceptance with Bluetooth and USB mice and keyboards, and Xbox, PlayStation and
  generic controllers remains incomplete, as do controllers whose right stick uses
  `AXIS_RX`/`AXIS_RY`.
- iOS: device acceptance remains incomplete, including mouse delta and scroll directions and scales,
  pointer-touch deduplication, Enter handling in focused text fields, and micro-profile controllers.

## Experimental hosts and extensions

Browser/Android implementation and CI checks do not close their complete join, pack,
transfer/reconnect, input/UI, audio, memory or hardware-performance acceptance matrices. Keep
browser gesture activation and background work within the host's event-loop rules.

Android GPU and driver acceptance:

- GPU validation errors, exit reports and Android 15 tombstones carry driver, pipeline and shader
  context. These diagnostics do not establish the cause of Android device-loss reports, and capture
  on an affected Adreno 730 remains unverified.
- Adreno 660: startup is confirmed after built-in shaders stopped forwarding matrix parameters;
  broader Android rendering acceptance remains incomplete. Qualcomm compiler startup faults still
  lack a reduced failing shader and affected-device acceptance.
- Proprietary Adreno: pipeline and shader-module creation is serialized through one device lock
  because v0.1.29 to v0.1.31 tombstones show two threads in its compiler. Builds with the lock still
  stop on Adreno 619, 735 and 740 (drivers dated July to November 2025) a few hundred milliseconds
  after the first menu frame. Qualcomm's and Arm's proprietary drivers now get SPIR-V 1.3 without
  `OpCopyLogical`. No affected phone has confirmed either change, so Adreno startup acceptance stays
  incomplete.
- Mali and PowerVR: adapters cull terrain on the CPU, because the compute cull lost the device on a
  tested Mali phone, and serialize pipeline creation after a Galaxy A04 / PowerVR GE8320 tombstone.
  PowerVR phone confirmation remains open. Terrain structs carry no bools, because Arm's r51p0
  offline compiler faults on merged bool members; Mali phones have not confirmed the fix. These
  vendor workarounds and target-device visual acceptance stay incomplete.
- Mali-G57, Mali-G78, Mali-G715 and PowerVR DXT fixture pipeline compilation failed before completed
  frames. Physical-device validation of the shader-translation fixes remains open.
- Proprietary Adreno Vulkan drivers use direct terrain draws after indirect draws produced empty
  frames on Adreno 619 and 750. Both devices pass the coverage, occlusion and reupload fixtures with
  this fallback; PowerVR GE8320 also passes.
- Adreno 650: disabling batching is a regression (21.6 against 26.0 fps), and both paths still trail
  vanilla's 113 fps. Half resolution measures 52.7 fps, so parity needs a cheaper terrain shading
  path and cheaper fixed passes rather than another submission change. Which shader feature
  dominates is unverified ([evidence](docs/evidence/android-terrain-draw-path.md)).
- The compact four-storage-buffer terrain table still needs paging when its combined sources exceed
  one storage binding.
- Full-app terrain streaming, shader-pack compatibility and fallback performance acceptance remain
  incomplete across physical devices.

Windows adapters:

- Intel DX12 drivers older than the `24.x` branch use direct terrain draws and FXC, after HD
  Graphics 520 with driver `23.20.16.4905` faulted in counted GPU-cull draws and lost the device
  under DXC. The version bound is from one report. A later recording shows direct terrain drawing on
  that adapter, but automatic FXC selection has not run on that hardware, and its terrain stays far
  over the frame budget.
- Auto avoids DX12 on Intel drivers below `31.0.101.3430`, the bound the 1.26.71.1 Windows client
  applies, but ranks a flagged driver ahead of WARP instead of rejecting it and ignores versions it
  cannot read. Auto also avoids Vulkan on NVIDIA drivers below 430, a provisional bound with no
  vanilla counterpart identified. Neither rule has run on affected hardware.
- WARP devices compile with FXC after two Windows 10 players crashed in `d3d10warp.dll` under DXC.
  The FXC rebuild has not run on those machines. GPUs without DX12 or Vulkan drivers, such as Intel
  HD Graphics 4000, still have only WARP, which is far over the frame budget; a hardware path for
  them would need a backend the renderer does not have.

Android local-world runtime:

- A packaged translator and pinned guest runtime run BDS; world create, save, stop, reopen, login
  and spawn pass on an Android 15 VM, including two consecutive runs with all external interfaces
  down. Earlier startup aborts leave reliability acceptance open. Full APK, physical-device, offline
  lifecycle, performance and 4/16 KB compatibility acceptance remain incomplete.
- Legacy and reverse name lookups still use the native resolver; only `getaddrinfo` uses Android's
  resolver.
- The exported certificate bundle's effect on service authentication and startup time needs
  acceptance; the ten-second startup and join target is unverified.
- Physical-phone timing, shutdown, storage and executable-cache acceptance remain incomplete.

Mobile rendering and system integration:

- Anti-Aliasing changes wait for background pipeline warm-up. Pipelines outside warm-up still
  compile on first use, hardware timing of the switch is unmeasured, and physical-device and
  startup-cost qualification remain incomplete.
- Displayed cadence, temperatures and clocks at 90 to 144 Hz are unmeasured on phones. On Mobile,
  Bedrock halves the rendered distance while the top screen shows a menu; that is not implemented
  because terrain drawing does not yet stop at the rendered distance. Bedrock's dynamic resolution
  is unverified outside Vibrant Visuals. Physical-phone performance acceptance remains incomplete.
- Device-window regression coverage does not close physical-phone navigation, cutout or gameplay
  acceptance.
- Document-picker imports: device acceptance and skin imports that need a sibling geometry file
  remain open.
- Mod updates: only the official mod's revision-aware declaration selects releases, new capabilities
  append a revision while older supported revisions stay, and newly requested permissions stay off
  until approved. Live published catalogue and reload acceptance remain open.

Touch, controller and text input:

- A Control mode option offers Bedrock's three touch modes. Unverified and provisional: which action
  each gesture performs on each target, crosshair visibility per mode, the turn threshold's
  sensitivity factor, D-pad axis values and diagonal rule, down diagonals, and sneak and sprint in
  the classic layout. Confirmed gap: the classic D-pad covers the start of bottom-left chat lines.
- With the utility dropdown the HUD's status rows span the hotbar's full width, as the pinned
  vanilla pack does; a matched native touch frame remains outstanding.
- Control resizing is a Cinnabar layout-editor feature with no verified Bedrock size range. The Use
  button's drag threshold and matched-device interaction and packet comparison remain unverified.
  The sensitivity curve, movement/action parity, remapping, cutout handling and physical-device
  layout acceptance remain open.
- Controller look follows vanilla's turn rate and curve at full deflection. The stick dead zone and
  partial-deflection response, a side-by-side comparison with the vanilla client and physical
  controller acceptance remain open.
- Finger-drag scrolling: native gesture calibration and full route/device acceptance remain open.
- Text entry: global people lookup, remaining gameplay text entry, Back during gameplay, chat IME
  composition, full composition support and device IME and Back acceptance remain open.
- Android switches between Touch and Keyboard & Mouse on device activity. Incomplete: phone, tablet
  and ChromeOS acceptance with USB and Bluetooth devices, uncaptured mouse use in menus, and
  touchpad and stylus classification.

iOS (`docs/ios.md`): on an iPhone 18 Pro Max (iOS 27) the IPA launches full screen, renders with
Metal, signs in and joins servers, including a Java shader pack; servers that send large packs need
the increased-memory-limit capability.

- The 120 Hz display link, Game Mode and opening the device-code page have no device evidence yet.
  Safe-area insets are not applied, so the Dynamic Island can cover HUD edges, and there is no
  render-scale option for the native 3× drawable.
- Shader-pack compiler faults can terminate the app; device acceptance of the background-thread path
  remains open.
- On-device first-run preparation, native crash capture, clipboard, local worlds and mods (no JIT)
  remain unavailable.

Mod host and server experiences:

- Local mods and server experiences still need runtime/input isolation, reload/reorder/removal,
  consent, custom screen transitions and media qualification. Unmeasured shared blur, element blur,
  route exits and current-world visual integration remain incomplete.
- Dragonfly client-part helper: cold-client bundle hosting, generated application Go message
  bindings and live multi-client transfer qualification remain incomplete.
- Packet mods that read world data need complete chunks, so their connections disable the blob cache
  on both login legs, and new packet grants take effect after reconnecting. Live server
  qualification remains incomplete.
- Server Experience helpers have a restricted launch on Linux only; macOS, Windows and Linux without
  delegated memory and pids controllers refuse it. CPU time stays unbounded where the cpu controller
  is not delegated, and path metadata, inotify and robust-list reads remain a known information
  leak. The Linux launch awaits independent security review, and the client does not call it, so
  production execution stays closed.
- Mod callback scheduling, fuel accounting, overrun recovery and suspension are implemented.
  Execution of the new regressions, live overrun recovery, suspension pacing and slow-device
  qualification remain incomplete.
- Block destruction batches bypass local mining time, reach and obstruction by explicit request;
  server acceptance and live qualification remain unverified.
- Raw input: held lists truncate deterministically at 64 keys, so overflow can differ from native
  gates. Live input qualification remains open. Wheel observations and chord reservations:
  physical-device and multi-platform acceptance remain incomplete.
- Action filtering, click caps, local weather overrides, actor reach requests and crosshair mining
  holds: populated-world interaction and rendering acceptance remain incomplete. Reach requests
  preserve attack eligibility, obstruction checks and ordinary block reach.
- Client-part drawing: hardware frame-cost qualification of block grids and mesh clips, and hardware
  performance qualification of the headless-captured planet / star-cube rendering, remain
  incomplete.
- [Mod projects](docs/modding/src/appendix/paired-projects.md) (`devtool mod new/build/run`): full
  rendered development-loop, complete server-helper delivery and personal-renderer port acceptance
  remain incomplete.
- Server Experience worlds, transfers, timers and actors are implemented through Server WIT 0.11.
  The shared-ID ship sample, live seat positions/link acceptance and mixed-client rendering, client
  epoch receipt, rendered destination readiness, crash recovery and live transfer acceptance remain
  incomplete. A block container's player-focus range is a provisional, incomplete value: native's
  per-input and per-game-mode ranges are not yet known.
- Cell overlays (Server WIT 0.10): text overlays (AE2's monitor amounts) are not implemented.
  `meshing/overlays` measures about 0.8 µs per overlay on mesh workers. Headless captures of
  overlays on the developer client and vanilla-client confirmation that the unknown block entity and
  hidden palette entries leave the host drawn alone remain outstanding.
- The local server's Dragonfly fork (`cinnabar-mc/dragonfly`, pinned in `tools/localserver/go.mod`)
  salts colliding custom block hashes and sends clients the salted states.
- Server policy can stop personal mods by stable ID, list modules to turn off and stop native
  freelook; it never changes settings, grants or bindings. The client does not show the policy or
  its reason to the player; the official mod's use of the lists, an author command that embeds a mod
  ID and live acceptance against a server remain incomplete.

Mod presentation:

- `render_material` face-coverage rules: headless captures verify activation, restoration, breaking
  and outlines; pack-reload and performance qualification remain open.
- `presentation` capability: tipped-arrow facts report the carried potion's durations until the
  native arrow duration is referenced, and displayed-client acceptance of the presentation
  parameters remains pending.
- Mechanics capabilities (sprint and sneak intents, control modes, use pulses, view tilt, camera
  positions, block search, panel pointer and wheel): populated-world and displayed-frame acceptance
  remain pending.
- JSON-UI HUD surfaces, text metrics, panel previews, portraits, scroll views, motion preferences
  and saturation overlays: displayed-frame pacing, complete rendering, populated-world and platform
  acceptance remain pending.
- Disabled crosshair inversion: Linux Vulkan in-world captures verify both modes with a
  resource-pack cursor; other platforms remain unverified.
- Packet-extension detached views and camera effects: interactive flight, perspective release,
  teleport, tilt and hurt-view acceptance remain unverified in a displayed client.
- Packet-extension world drawing: headless camera, box/tracer and menu captures exist; actor
  silhouettes, coloured full-block highlights and broad platform / hardware-performance acceptance
  still require validation.
- Backdrop and element blur: executed GPU checks and measured frame-budget acceptance remain
  pending.
- Dimension transfers retain guest memory and HUD surfaces: fresh live transfer acceptance remains
  pending.
- Server-day HUD rows: executed checks and populated-world acceptance remain pending.
- Personal HUD editing belongs to the first-party mod. The host layout editor serves only the
  built-in touch controls; mods draw their own artwork and build their own editors.

Enhanced rendering remains restricted until its GPU faults and freezes are resolved. Diagnostics or
bounded fixtures do not establish safe general gameplay use. Its MSAA nametag composite blends
against resolved scene colour, so labels partly occluded by world silhouettes get a dark edge
fringe; per-sample composition is incomplete.

Experimental Java shader packs (Iris/OptiFine format) are built into every client channel and start
Off. `shaderpack` translates packs and the render host runs Iris's frame.

- Terrain expansion needs nine compute storage buffers, so shader packs cannot load on adapters
  limited to eight; reducing that requirement remains open.
- Desktop and Android translate in a limited child process. iOS translates on a thread whose
  compiler faults can stop the app; device acceptance of that backend remains open.
- DX12 uses integer-backed fused dot accumulation. Windows CI's D3D12 adapter returned NaN for a dot
  step with an infinite operand and flushed a subnormal addend, both of which WGSL permits. Other
  non-finite samples on D3D12 are unchecked, and subnormal operands are only checked up to flushing.
  Hardware DX12 pack acceptance remains incomplete.
- Android can add only `.zip` packs, because its document picker selects files and folder packs need
  a folder picker.
- Zero-cost acceptance while Off is incomplete: matched shader-feature-off versus feature-on/no-pack
  startup, frame-time, memory and visual acceptance across supported backends. A software-Vulkan
  pair has identical world pixels and GPU allocation totals, but variable startup/menu timings and
  unmatched menu-preview phases prevent acceptance. Hardware Vulkan, Metal and DX12 timing, memory
  and visual acceptance remain open.
- Vertex inputs: drivers may alias an implicitly located input onto another enabled array, which is
  not modelled; a fallback program drawing lines still leaves them unbound; and a core-profile stage
  that declares one and also reads its compatibility built-in still fails with duplicate locations.
- Geometry shaders: triangle acceptance remains incomplete. Other geometry topologies, interface
  blocks, layered outputs, non-literal layout values, full-screen geometry stages and geometry
  programs with pack storage buffers are unsupported.
- Translation gaps: comma expressions containing void calls; per-sample (`sample`) varying
  interpolation, which translation drops; full GLSL preprocessing compatibility; complete Iris type
  checking and target-dependent return overloads; array-bound folding of aggregate values and
  built-in calls; constant folding for half-float packing and bit casts; computed custom uniform
  expressions using `centerDepthSmooth` beyond float aliases. Shared loose uniforms still need
  stage-local type and constant resolution, equivalent array declaration matching and isolation from
  unrelated stage globals. Whole boolean uniform arrays and partially indexed rows still need
  logical value conversion.
- Frame gaps: stage pre-flips (`flip.<stage>_pre.<buffer>`) and Iris's explicit-flip ordering;
  drawing the solid hand's glint before deferred passes; geometry-host composition of celestial
  layers, effects without depth writes and private-depth first-person scenes, which keep the native
  scene copy; actor and legacy leather colour masks, multitexture materials, dissolve pairs, beacon
  beams and additive rays, which keep native composition; native layers behind pack-rendered glass
  or water, whose final depth can hide those layers; autofocus on cutout pixels, liquids and
  entities; packs without geometry programs, whose `depthtex*` and `centerDepthSmooth` read the
  Vanilla scene depth with its translucent layers.
- Java sky and fog time curves and sunrise colours remain provisional. Pack rain samples a sheet
  scattered from the Bedrock rain sprites rather than Java's texture, and weather vertices carry
  open-sky light rather than each column's light.
- In-game acceptance across packs and platforms remains incomplete; Metal is unverified.

`registryc --kind java-mapping` generates `crates/assets/data/java-mapping-v2259.bin` from the
GeyserMC data pinned in `assets/geyser-mappings-source.json`. States Geyser never produces take the
closest same-block state and are flagged approximate; Bedrock-only biomes and blocks stay unmapped.
The mapping has no texture names, so the provisional PBR texture-name table waits for a
model-derived source.

Runtime pack compatibility still includes custom texture inheritance/tints, authored geometry and
block/item component behavior beyond the currently supported cases.

Marketplace delivery is implemented, with its in-game entry points hidden until the marketplace
launches publicly; see [marketplace installation](docs/marketplace.md). An initial website send
whose compatibility check or installation fails after handoff to the library worker is not retried
until an account change or restart. Production deployment and real-domain/cross-platform interactive
acceptance remain incomplete. No vanilla parity gate is closed by this optional client feature.

See [Android](docs/android.md), [iOS](docs/ios.md),
[mods](docs/modding/src/appendix/paired-mods.md), [server experiences](docs/server-experiences.md)
and [experience runtime](docs/experience-runtime.md) for existing implementation contracts.

## Acceptance and release qualification

Use the current [live-testing guide](docs/agents/live-testing.md) as the single owner of reference
hardware, frame/hitch, streaming, join and capture budgets. Capture the rendered result on the
relevant platform and scale; distinguish hidden-window pixel coverage from displayed-frame pacing
and OS input/focus evidence.

Profiling and benchmarks:

- Stage profiling reports thread CPU time beside wall time; native clock accuracy and sampling
  overhead still need hardware acceptance.
- Android's profileable APK: full APK and physical-device profiler acceptance remain incomplete.
- The scripted resident-render benchmark can cross backends, culling modes and DX12 compilers. No
  matrix has run on Windows hardware yet. The `ffa_crowd` scene has no hardware run or nightly job
  yet, and `scripts/perf_paired.py` compares paired CPU runs by hand. Visible-cohort readiness,
  authoritative streaming routes, GPU source-frame coverage, repeated-run confidence intervals,
  shipping-artifact equivalence and hardware release qualification remain incomplete.

Joins, memory and uploads:

- The join peak on a 16 GB host, rejoin rebuild latency and menu-memory acceptance remain
  unmeasured.
- Menu artwork uses a provisional byte budget of four full artwork atlases. Menu route-cycle
  captures must still qualify the retention budget, re-decode latency and memory savings.
- Worker rig-plan preparation and measured cold arrival latency remain open acceptance work.
- Cold UI and inventory updates, pack reload, and hardware join, reload and frame qualification
  remain open and need the full capture matrix.
- Real memory-pressure acceptance and recovery of Bevy-owned view targets remain incomplete.
- Discrete-GPU memory placement, pressure recovery and frame-pacing qualification of terrain arenas
  remain incomplete.

Check deterministic work in CI: bounded queues, invalidation, stale-work rejection, retained memory,
allocations, uploads and unnecessary rebuilds. Measure release performance on hardware; existing
source refactors and unmeasured optimizations remain incomplete performance evidence. Preserve
packed terrain storage and shared render resources while measuring implementation choices under the
architecture policy.

Windows raw mouse: frame pacing with an 8 kHz mouse remains unmeasured on Windows hardware. In-world
screens with a free cursor still receive every raw report, and gameplay reports are handled one
message at a time without the menus' bound; buffered reads are unmeasured.

- [ ] GPU device loss is an app-wide gap: the renderer has no device-loss path or test seam, so no
  subsystem recovers a lost device. Pipelines, bind groups and uploaded textures, materials and
  Enhanced maps included, are lost with it.

Release qualification starts from a clean install and covers sign-in, a server, a Realm and a
friend's world, survival movement/building/mining/containers/crafting, chat/forms, resource packs,
and an offline local world followed by reload. Required platform, parity and performance evidence
must be complete for the claimed release scope. Keep the completion ledger consistent with this
checklist; no historical green test or isolated fix silently completes the surrounding gate.

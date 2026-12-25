# Cinnabar roadmap

Implementation status and acceptance requirements live here. Change history is in [generated release
notes and merged PRs](CHANGELOG.md). The [completion ledger](docs/evidence/gates.toml) records
acceptance evidence; the [workspace map](docs/architecture/workspace.md) explains code ownership.

## Maintaining this plan

- Update the existing section when scope, remaining work or acceptance changes: say what exists,
  then the confirmed gap or missing verification. Keep entries short; detailed behavior belongs with
  its code or reference docs.
- Keep provisional behavior and missing evidence explicitly incomplete. `Open:` marks behavior,
  acceptance or evidence that is still incomplete. A merged PR, passing unit test or refactor does
  not by itself close a parity or performance gate.
- The architecture check requires each phase requirement ID exactly once in its owning phase below
  and once in the completion ledger, whose header explains its fields.
- `tools/architecture/policy.toml` caps this file's size: shorten or replace text to make room, and
  add no PR diary or second changelog.

## Current priorities

1. Resolve confirmed terrain, actor, movement and UI gaps with version-matched evidence. Bedrock
   26.70 terrain parity is incomplete for disc presses and icicles. Ice crystals project through the
   amethyst-cluster twin; their retail rendering and interaction acceptance is incomplete. Brittle
   ice still needs a movement parity check.
2. Qualify frame pacing, streaming, joining and retained memory on the reference hardware.
   - Vulkan has no GPU admission, unlike Metal and DX12. Open on hardware: displayed cadence, input
     latency, surface-reconfiguration stalls, macOS automatic VRR and fullscreen VSync-off cadence.
   - Detecting a driver or display that holds frames at the refresh rate with VSync off is untested
     on hardware.
   - Windowed DX12 with VSync off still hitches while DXGI holds the swap chain's latency handle.
     The cause is unconfirmed: PresentMon must show whether Windows or the GPU retired the two
     preceding presents late.
   - The frame-time effect of acquiring swap chain textures after frame preparation is unmeasured on
     Windows DX12, Vulkan and Metal hardware.
   - Open for launch (`devtool startup`): the effect of DX12's persistent shader bytecode on Windows
     hardware, other persistent built-in shader caches, background compilation of remaining world
     pipelines and release hardware qualification.
3. Verify complete session and input paths across supported platforms.
4. Simplify existing subsystem ownership without adding unnecessary crates or adapter layers.

**The unchecked boxes below are acceptance requirements, not absent features.** Inherited criteria
have not been fully audited against current code: check the implementation and later evidence before
treating an entry as new work.

## Offline gameplay replay

Desktop keeps a rolling camera timeline, saves it with nearby terrain, and edits and exports clips
offline as silent MP4 with FFmpeg. Incomplete: world changes over time, actors, chat and coordinates
with their visibility options, audio, custom-pack fidelity, terrain beyond the saved area, saved
edits, moving the free camera by touch, opening and exporting on mobile, and device qualification.

## Phase 0 — End-to-end acceptance

- [ ] Complete a sustained streamed-world acceptance run: join, move at speed, and break/place
  blocks to exercise live remeshing. Resolve outstanding command/protocol conformance findings,
  classify every decode error, and qualify frame and mutation latency against the [live-testing
  requirements](docs/agents/live-testing.md).
  - The renderer-free client's attack, mining, use, container and form handling is unverified
    against BDS, Geyser and Lunar servers and has not been compared with retail Bedrock.
  - Open: live comparison evidence from opt-in captures of pick geometry, input-frame identities and
    remote actor time.
  - Live custom-dimension transfer acceptance remains open. Without an overworld definition,
    Overworld, Flat and Void keep Y -64..320, so vanilla's 0..256 choices for them (a level flag and
    a base-game-version gate) are incomplete.

## Phase 1 — Core service

The Go core owns authentication, encryption and upstream transports; Rust owns client behavior.
Changes need current protocol conformance, bounded framing and lifecycle coverage. The pinned target
comes from [the target manifest](assets/bedrock-target.json).

- Batch intake has no packet-count cap. Open: live replay seek/teleport qualification and
  version-matched native batch-size acceptance.
- New matchmaking, stonecutter selection, cursor dragging, block passengers and registered audio
  packets are decoded, counted and skipped until their client features are implemented.
- Fire and wire connection states have empty collision. Open: their collision, selection and
  connection-rendering acceptance.
- Disc presses and icicles stay reserved because their new state geometry is unverified. Open: their
  collision, selection and rendering acceptance. Reserved states, including education blocks such as
  underwater TNT, draw full cubes of the pack's `missing_tile`; their real art in packs that
  describe them is not mapped.
- Open: native acceptance of the combined hotbar-slot renderer, retail resource-pack and full-client
  acceptance, and, until their native dispositions are verified, Frostbite presentation, freezing
  potion facts and ice-ball targeting and use. Aux-state item routing retains the legacy owner
  catalog and needs current-version acceptance. Brittle ice, ice balls, ice crystals and icicles
  keep missing-item presentation until their pack routes are verified.
- Open: live Windows acceptance of recovering invalid saved tokens through device sign-in.
- Linux login claims Windows desktop because Lifeboat rejects its Linux device claim; live Linux
  authentication through StartGame is verified. Open: Linux full-client rendering and acceptance on
  other servers, native Windows device authentication and other platform registrations (Xbox sign-in
  still uses the Android OAuth registration), and live acceptance of native device claims across
  platforms.
- Offline logins: unusable profiles stay ephemeral and earlier random UUIDs are not recovered. Open:
  rendered pause-menu reconnect acceptance.

## Phase 2 — World rendering

Implemented: terrain meshing, packed biome storage, biome tint preparation, and cloud and weather
rendering.

Render Resolution and `HardwareTier`-sized Video presets, incomplete:

- The tier budgets, the 50% floor and upscaling cost need frame-time and image checks on Low and Mid
  hardware, including fullscreen transitions and moves between displays. Preset sizes need
  frame-time and memory captures on Low, Mid and High hardware.
- Dynamic Resolution (opt-in, Vanilla renderer only, no Bedrock parity claim), missing hardware
  captures: the hitch of each step, HUD sharpness on the first step from 100%, and 5-minute
  GPU-bound and CPU-bound stability on DX12, Vulkan, Metal and one Android device at 1x and 2x MSAA.
  iOS GPU timing is unverified.
- Displayed surface recovery on Vulkan, DX12 and Wayland, oversized native-window resize,
  displayed-frame pacing and complete resize/platform acceptance.
- Entity Distance: frame-time captures in a mob farm are outstanding.

### Terrain, materials and biome acceptance

- [ ] Close server-pack block and entity material parity, tracked in the [material evidence
  matrix](docs/evidence/material-system.md); a row closes only when it is `implemented` with a named
  test. The entity material declaration, definition and name bounds are unverified implementation
  limits; past them a material draws without one. A Graphics Mode change applies from the next pack
  application, not to loaded packs.
- [ ] Defer or stream server block texture-set surface layers that exceed the overlay's remaining
  terrain byte budget or page capacity (incomplete). They are dropped and their set draws colour
  only; that budget is an implementation limit, not a verified native one. No renderer reads
  these layers yet.
- [ ] Render stencil state. Entity materials carry the stencil fields, but tests and writes are not
  drawn; the stencil rows need a stencil-capable scene depth target.
- [ ] Capture material performance. The join, streaming and frame-budget gates in
  `docs/agents/live-testing.md` need release captures on the reference M3 Pro and low-end laptop;
  none exists yet.
- [ ] Close the opaque texture slice with matched native views, full-view remesh qualification, and
  fresh combined memory and steady-CPU measurements, plus furnace, blast furnace and smoker native
  visual comparison and runtime replacement-pack acceptance.
- [ ] Close cutout-cube and leaf visual acceptance. Preserve independent geometry, occlusion and
  cave-connectivity semantics, packed quads and coverage-preserving mips. Matched-background and
  complete replacement-pack acceptance remain open.
- [ ] `P2.5-NATIVE-BIOME` — Qualify existing biome palettes and grass/foliage/water tinting against
  native output while preserving packed storage and the shared quad contract. Matching colour at
  negative coordinates against a retail capture is unverified. Terrain particles use the dimension
  biome fallback until their column is published. Open: initial-join rendered colour acceptance.
- [ ] Confirm or replace provisional biome blending using version-matched radius and kernel
  evidence. Cover abrupt boundaries, special foliage, custom-biome fallback, missing neighbours,
  replacement, teleport/eviction, GPU output and performance.

### Block-family and gallery acceptance

- [ ] Qualify static/non-cube models, blend/water and flipbooks, including native presentation and
  animation. Identify unsupported states before adding implementation.
  - Hopper geometry is a provisional fallback. Open: matched dimensions, lighting and
    replacement-pack acceptance.
  - Open: end-rod final-frame outlines and third-person held-item qualification, matched
    chest-particle presentation and custom destruction overrides, and matched in-world
    mining-particle captures.
- [ ] Qualify legacy particle events (`LevelEvent` `0x4000 | type` and 2009), which use the native
  `ParticleType` enum. For types without a dedicated handler, native emits one particle manually;
  Cinnabar runs the pack emitter instead, so burst counts may differ, and dragon breath (49) stays
  unmapped because its lingering emitter needs cloud variables. Types 1, 25 and 52 have no
  identified native handler; the 1.26.60 client handlers are not yet compared.
- [ ] Close straw-bed native-gallery and replacement-pack acceptance, sleeping and in-game breaking
  cracks. Beacon base/core/shell compilation is provisional: the base's 0.1-pixel bottom offset
  rounds to the model grid. Open: matched beacon world and replacement-pack captures, carried-item
  presentation and finer coordinate precision.
- [ ] Qualify compact templates for slabs/stairs, thin attached faces, paired doors, trapdoors,
  connected panes/fences/gates and static chest/sign models. Keep conservative culling and
  connectivity until exact face-coverage behavior is verified separately.
  - Open: Acacia texture-boundary sampling of inventory fences, complete world-wall material,
    lighting and gallery acceptance, and fresh integrated-frame acceptance. Native wall/gate
    inventory parity is unverified.
  - Bamboo fences and gates: exact compositing bytes and replacement-pack acceptance remain open,
    the down/up quarter-turn direction of turned rail and slat tops is unverified, and world fence
    rails omit the outer end faces.
- [ ] Qualify weeping and twisting vine placement prediction. Slabs and other partial supports wait
  for the server, and full blocks that vanilla rejects, such as invisible bedrock under twisting
  vines, are not yet excluded.
- [ ] Qualify ladder placement prediction. Only a side-face click on a full, non-leaf support is
  predicted; other supports and any fallback to a different wall wait for the server. Native
  `LadderBlock` support rules are unverified.
- [ ] Predict bed placement. Beds are drawn only from the server's update; native places both halves
  and colors them locally, so a prediction needs the same block entity color. The local room check
  accepts any non-empty support. Unverified: stricter native support and liquid rules, the red
  default for a bed with no known dye, and the break-crack height. A foot entity in the neighbouring
  chunk recolours the head only after the head's own chunk next changes.
- [ ] Close paired-door presentation and interaction acceptance: lower/upper state resolution,
  cross-subchunk neighbours, missing pairs, highlights, cracks, directional replacement-pack
  artwork, native-server toggle/picking input, and hand-use prediction's matched server and artwork
  acceptance.
- [ ] Close redstone component visuals: a locked repeater's bar in place of its delay torch needs a
  neighbour check.
- [ ] Close barrel/trapdoor visual acceptance, including facing/open states, grain, carried items,
  edge UVs, replacement materials and different texture resolutions.
- [ ] Close chorus visuals. Drawing selects arms from the neighbours, as the 26.30 reference does.
  Whether the 1.26.60 client instead reads the connection states, which a 1.26.61 server keeps set
  the same way, is unverified.
- [ ] Close sculk block visuals. Tendrils ignore the dimmer vertex colour of the inactive and
  cooldown phases, and calibrated sensors keep their provisional shape without tendrils, crystal or
  facing-mapped faces.
- [ ] Close directional cube face mapping with native-server captures of furnace-family cubes,
  looms, stonecutters, pumpkins, observers, crafters, dispensers, droppers, pistons, jigsaws and
  vaults. Piston gaps:
  - Arm collision and pushes follow simulated progress, as native does; arm rendering still follows
    the reported progress and wall time.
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
- [ ] Close gallery acceptance with matched native views of fixed-state client captures: chiseled
  bookshelves, resin clumps, selector-alias opaque cubes for axes, TNT and deprecated states, cactus
  overview, stacked, grazing and inset-top views, cake at representative bite states, and farmland
  at representative moisture states.
- [ ] Close candle and candle-cake native-world presentation acceptance, including smoke and flame
  placement against a native view.
- [ ] Voice the lit candle's ambient crackle: its callback consumes the shared roll, but no ambient
  block callback routes a sound to the audio engine yet.
- [ ] Close crop comparison, sub-unit sprite geometry, atlas-edge UV calibration and torchflower
  positional variation.
- [ ] Verify nether-wart geometry and selector acceptance independently of other crops.
- [ ] Select terrain-array entries for the remaining block classes. The families in the input
  crate's open-array check (copper bulbs, cocoa, eggs, nether wart and others) still draw entry zero
  until each class's variant source is verified.
- [ ] Draw the second crossed layer of open eyeblossoms (the orange eyes) and firefly bushes at its
  fixed full brightness; model quads carry no fixed light, so only the first layer draws. Placed
  eyeblossoms and pitcher plants have no side-by-side native render yet.
- [ ] Close all fixed slab/stair gallery poses with matched native views and a clean
  mutation-to-visible/performance run. Do not mask backend/presentation faults with speculative
  renderer changes.
- [ ] Close vine attachment-mask, neighbour, connectivity and texture/UV acceptance. Adjudicate glow
  lichen and sculk vein separately.
- [ ] Close the exhaustive residual-family inventory for the pinned target. Every non-air state
  needs an authoritative accepted visual, with zero diagnostic/provisional-fallback counters and
  current resource-cost evidence. Open: leaf litter's matched native visual and replacement-pack
  qualification.
- [ ] Close thin-fence native acceptance. Glass-pane rails stay unculled and one-sided: native culls
  them only against neighbours that hide them anyway, and its blend-layer backface state is unread.
  No side-by-side native render exists yet.
- [ ] Close native placement and rendered acceptance for coral fans (floor/wall orientations and
  replacement-pack artwork) and tripwire hooks (facing, attachment and signal states).
- [ ] Close shelf acceptance: native gallery across poses and powered states, pack-pixel fidelity
  and live replacement packs. Read the 1.26.60 client's shelf tables; bounds, front selection and
  face regions match the 26.30 ones.
- [ ] Close scaffolding foot-ring support: the world model selects its foot ring from the fire
  top-support fallback or scaffolding below, which approximates the native block property across
  non-cube blocks. Top and bottom culling against neighbouring scaffolding has no native comparison.
- [ ] Close the static-sign gallery and native visual acceptance, and establish exact
  standing/hanging sign board, post and support geometry, UVs and GPU/native evidence. Current
  dimensions are provisional.
- [ ] Complete every exact-state GPU gallery page for the pinned inventory, with exact palette
  readback and matched native views. Derive page/state totals from the current inventory; support
  fixtures do not count as targets.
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
  updates, animation and item contents. Open: banner and spawner native visual and hardware frame
  qualification, retail acceptance of standing on an opening shulker lid, and matched interpolation
  timing of local actor displacement.
- [ ] Close protocol/content integration findings and required upstream fixes.
- [ ] Verify invisible-block presentation (barriers, light blocks and structure voids). Unverified
  against native code: the main-hand-only held check, the unidentified level-renderer options and
  services that also gate or force the layers, the near-chunk limit, sprite size and alpha cutoff. A
  native frame comparison is missing.
- [ ] Detail quads that native tessellation draws after a cuboid without a new vertex colour or
  light keep the last drawn face's shade and final vertex light: bamboo leaves, lantern handles,
  candle-cake wicks, sea pickle caps and tips, brewing-stand panels, the stonecutter saw and candle
  wicks. Inset cuboid faces, such as bamboo stems and candle sides, still pick the nearest AO corner
  instead of interpolating across the face with the stalk's random offset, so the inherited light
  can differ from native.

### Lighting, atmosphere and publication

- Shared encoded fog, open: matched-output GPU timing, Metal acceptance, encoded attachment output
  and material specialization.
- Chunk occlusion culling and indirect draws, open: DX12 hardware frame-time and visual acceptance,
  matched-output frame-time and movement qualification, and hardware cost calibration. Vulkan raster
  occlusion (`CINNABAR_TERRAIN_RASTER_OCCLUSION=1`) stays off by default pending hardware
  acceptance.
- Skipping terrain sections wholly past opaque fog: matched live captures and frame-time
  measurements are pending.
- Open: matched-scene encoding-time and target-GPU qualification of coalesced sorted water draws.
- [ ] `P2.7-ATMOSPHERE` — Complete lighting, day/night, sky, fog, weather and cloud acceptance,
  together with the remaining terrain publication and remesh qualification.
  - Whether the game clears a server fog stack on a dimension change or respawn is unverified; it
    lasts until the next stack or session.
  - Powder snow fog and the removed freezing overlay lack a side-by-side comparison with the retail
    client. Missing: the blend between media as the camera crosses a block boundary, near-plane
    sampling, spectators in lava, and scaling water, lava and powder snow fog color by
    `0.5 + 0.5 * block brightness`. Clouds draw through the fog, server fog is ignored in custom
    dimensions whose camera biome has no visual profile, and shader packs always get the default
    powder snow `fogColor`.
  - Vanilla dynamic light (default off, on in Quality and Ultra) is a lightmap-based prototype. Its
    strength/radius curve (2-8 blocks) is an incomplete approximation pending a version-matched
    behavior reference. Source color is fixed, nothing occludes or shadows it, the first-person hand
    keeps vanilla lighting, and the shader-pack renderer lacks it. Open: rendered texture contrast,
    source blending and performance acceptance.
- [ ] Classify and remove moving bands/static under camera motion using coherent resident, frustum,
  submitted and GPU-completed identities, and identical-scene release FIFO/Immediate presentation
  comparisons. Change culling only when evidence proves a missing draw.
- [ ] `P2-CHUNK-PUBLICATION` — Qualify initial publication, steady streaming and full-view remesh
  against current frame/join/streaming budgets. Attribute decode, light readiness, queue wait,
  worker time, upload, submission and present latency independently. Open:
  - Hardware dirty-to-visible latency, matched burst-frame, streaming and join qualification,
    saturated-producer frame and service-reclaim qualification, and matched-output preparation
    captures.
  - Hardware allocation, idle-memory and return-to-flight measurements for meshing workers.
  - Terrain requests carry at most 1,024 positions, because common server software disconnects above
    that. Request splitting and retry timing are unverified against retail.
  - Newer SubChunk terrain deliberately replaces an older reply still waiting for blobs, for servers
    that answer misses with new replies; vanilla discards the second reply. How vanilla orders block
    updates and full columns behind missing bodies is unverified, and no retail side-by-side run has
    covered this.
  - The cache recovery interval is an internal liveness policy. Open: recovery of a permanently
    missing full-column body and sustained high-speed hardware qualification.
  - On a cold first column, the one-shot loading completion can be sent after the recovery interval
    while presentation and movement wait for terrain. A stalled writer or reader can still
    initialize early. This timing is provisional and unverified.
  - Sparse startup without a publisher update is verified only for an empty world. Open: complete
    server-form and gameplay acceptance.
  - Native low-memory recovery acceptance for failed terrain generations remains open.
- [ ] Close far-terrain hardware and visual acceptance. It is Off by default; no capture or profile
  exists yet.
  - Required: owner-approved captures of transitions, both layers and End islands; on/off profiles
    at 32+ chunks with quad counts, frame cost and tier budgets on UHD 620 and Metal; a flight at
    128 blocks per second without a hitch; a retail comparison in the Overworld and the End; and a
    live capture under an [opted-in](docs/reference/shader-pack-far-terrain.md) shader pack, with no
    frame-cost change under one that has not opted in.
  - Known limits: the Nether and custom dimensions have none; a Java shader pack's `dh_*` programs
    are not run; Overworld caves buried over 32 blocks under a column's lowest surface are not
    stored; columns cached before ice and glass had their own kind draw them solid until seen again;
    far water hides more of its bed with depth, unlike near water; snow building up on seasonal
    leaves does not reach far tiles until the next reload; light is an estimate until a lit column
    is summarised again on leaving full detail or the loaded area; and tier ceilings come from tile
    counts, not hardware captures.
- [ ] Close mesh-neighbour readiness acceptance with slow-delivery and seam coverage. Distinguish
  eligible horizontal columns from the provisional full-neighbour/quiet-time fallback; its timeout
  is not established native behavior. New columns within two chunks renew it, so slow delivery can
  still mesh a chunk before the next ring reaches it.
- [ ] Close publisher membership/retention acceptance using FIFO-committed announcements and epoch
  identity. Keep raw-radius classification and confirmed player interest separate; no single
  enumerable Euclidean disk defines all server cohorts.
- [ ] Recheck reported sun/moon background rectangles and filter-edge artifacts using decoded pinned
  pixels and mip-edge tests across bright/dark skies and every moon phase. Fix any reproduced
  defects, then close fresh release/native sun and moon comparisons, including horizon and
  filter-edge cases.
- [ ] Close precipitation geometry, wrapping, UV, occlusion, density and smoothing acceptance.
  Native wind/permutation, turbulence, block-light tint and view flags remain unqualified where the
  current implementation is provisional.
- [ ] Close volumetric cloud/layer acceptance from above, below, within and at grazing angles,
  preserving world anchoring, weather/fog fades and bounded GPU work. Against a fresh accepted
  native gallery for the pinned target, confirm texture scale, height, thickness, silhouette, face
  shading, seams, drift, day/weather/sunrise colour and distance fade; historical profile
  approximations stay incomplete until calibrated. Then independently review and live-verify the
  final finite-cloud result.

The [family inventory](docs/phase-2-family-inventory.md) is a historical baseline; regenerate target
inventories from the current manifest before qualifying them. See the [rendering
reference](docs/reference/rendering.md) and [chunk-pipeline
architecture](docs/architecture/chunk-pipeline.md).

## Phase 3 — Movement and the local player

Implemented: movement, collision and prediction, semantic input and the client interaction adapters.

- [ ] `P3-MOVEMENT` — Close movement, collision, prediction/correction and live-server acceptance
  for the pinned target.
- [ ] `P3.4-INPUT-CAMERA` — Close semantic input, camera and device-specific behavior. Touch remains
  open even where a narrower scenario verdict does not require it.

Inherited movement acceptance covers sprint/double-tap/toggle timing, forced sneak/crawl, mode
entry/exit, flight, swimming/gliding, liquid correction and scaffolding descent.

Local physics matches one 1.26.70 recording's positions, deltas and move vectors: flat walking,
sprinting, sneaking, low openings, ledges, still water, creative flight, teleports, knockback,
corrections, attacking and mining.

Movement and collision:

- Unverified, because no such comparison exists: the attack and mining packets themselves, gliding,
  riptide, climbing, scaffolding, flowing liquids, bouncing blocks, touch, gamepad, server friction,
  air drag and bounciness attributes, a full session of matched input packets, and the raw jump and
  sneak flags under a server input lock.
- Waiting for late chunks, incomplete: a correction holds the waiting ticks already recorded instead
  of checking their chunks again, and any unloaded chunk a tick queries starts a wait, not only the
  player's own column. An earlier revision matched a 1.26.70 recording of teleports by phase.
  Unverified: this revision's packets byte for byte, dimension changes, corrections or server
  flag writes around a wait, and flying, gliding, swimming, riding, respawning or walking into
  missing chunks.
- Auto-steps ignore ceilings above the starting head along the path. A retail packet comparison is
  outstanding.
- Ejection and pushes out of overlapped blocks: only a teleport into one block has a retail packet
  comparison.
- Against BDS, retail enters a 1.5-block opening on the tick sneak is pressed, one tick before
  Cinnabar; what selects between the two orders is not identified. The riptide release tick, open
  flowing water and the tick powder snow and soul speed change the speed attribute also still draw
  small corrections.
- Lava's pull on a submerged player whose gravity the server cleared is unverified. Movement speed
  attributes above 32 are ignored to keep collision queries bounded; vanilla's limit is not
  confirmed.
- Water currents ignore a custom block's `minecraft:liquid_detection` and assume `red_shrub` lets
  water past like other plants.
- Unverified: the tick a crawl resizes the player, lifts by a piston whose arm block arrives a tick
  after it moves, and the position change when farmland is trampled.
- Outstanding: live strict-server acceptance of the surface-exit and wet-jump [sprint
  stops](docs/reference/swimming-trigger.md), and native rendered acceptance of server sprint resets
  and corrections.
- Elytra: rendered acceptance of sprinting and Speed-boosted glide camera motion is outstanding.
  Whether an Instabuild glider's jump-held climb reads the glide flag before or after the same
  tick's stop check is unverified.
- Rockets carrying an owner in actor data are hidden as attached; that mapping is inferred because
  the native query body was not readable.
- Incomplete: first-tick terrain seeding, coordinate/query recovery and broader custom geometry.

Local presentation:

- View Bobbing, incomplete: the vanilla `third_person` preset's `minecraft:camera_player_bob`
  component, which would also carry hurt and death camera motion, is not confirmed. In-world
  rendered acceptance is outstanding.
- Spectator camera: the view ends once the watched player leaves the server's tracking range.
  Real-GPU rendering, remote servers and sneaking, swimming or gliding targets are unverified.
- Confirmed gap: the HUD paper doll draws an elytra as chest armor boxes, not the attachable's
  wings.

Touch and aim:

- Incomplete for the touch and classic control modes: picking from the camera origin in third
  person, the idle selection between touches and camera-actor substitution.
- Incomplete: world fingers other than mining drags turn the view only past a travel threshold and a
  use hold ends there, while vanilla turns from the first movement and keeps either hold pressed
  until the finger lifts.
- Incomplete: a touch control pressed twice within one frame presses once, as touch has no ordered
  event stream like desktop, and a control handed from one finger to another stays held instead of
  releasing as vanilla's does.
- The touch control that toggles flight height, and touch descend, are missing.
- Vanilla reports the normal play mode for about the first second of input after joining, then the
  screen mode. Cinnabar reports the screen mode from its first input; what ends the first phase is
  not identified.
- Keep raw, analogue and processed input semantics distinct.

Vehicles:

- Boats: rendered BDS acceptance covers straight and turning rows only. Whether vanilla sends the
  paddling input flags from the keyboard, and how it handles server motion of a predicted boat, are
  unverified. Open: horse prediction and boat-to-boat collision.
- Boat hulls' depth-only water box, incomplete: vanilla drops it while the block above the boat is
  liquid. A shader pack that draws water still shows it in the hull. Authored hulls get no box,
  unverified against vanilla. Depth-tested mod highlights leave out the parts of the hull and riders
  under the box.
- The local player's passengers do not block its predicted movement: provisional and incomplete,
  because the native collision rule is unverified.
- Deviation: vanilla drops a passenger link whose actor is missing at its tick and relies on
  spawn-embedded links; Cinnabar keeps it until either actor is removed, so a server that never
  re-links still seats the rider.
- Client-side dismount placement gaps: passing through the vehicle just left (vanilla's overlap
  handling in its swept collision could not be read) and the still-vehicle motion threshold are
  unverified; each block counts as one box around its collision shapes; blocks vanilla exempts by
  flag or state other than scaffolding are not exempted; legacy worlds' older exit patterns and
  activator-rail ejection are not implemented; until the server's unlink arrives, the HUD,
  inventory, item use and mining speed still treat the player as mounted.
- [Rider seats](docs/reference/rider-seat-origins.md): live bench camera/body alignment and special
  passenger families remain unqualified.

Corrections and server authority:

- Animation-only flags must remain separate from gameplay and correction authority.
- Incomplete: block-climber flags, custom collision definitions, transition-tick packet ordering,
  live-server evidence for server-driven gameplay pose, item-use and Riptide adoption, and broader
  live-server qualification.
- Snapped corrections and teleports, open: acceptance on servers that stamp their own clock.
- Eased local moves, incomplete: travel ordering, using collision-origin availability as terrain
  residency, the grounded interpolation adjustment, correction-path handling for mounted targets,
  broader exact-version confirmation and live acceptance.
- Whether vanilla slows the tick on which an item without a held use completes is unverified. Two
  further stack properties, including charged-item state, remain unmapped in the retained item data
  used for release validation.
- Held-use repeats, incomplete: custom items with a short `minecraft:use_modifiers` duration act
  once per press but should repeat, and firework rockets and food at full hunger repeat but should
  not. A goat horn repeats during its own use instead of after it. Bundles, goat horns, ender eyes
  and custom throws predict no swing, use or stack change. The packet cadence has no retail
  comparison.
- The tick on which a Riptide mob strike lands is unverified: a local dedicated server bounced the
  player about two ticks after the client did.
- Open: live-server pickup, remote-player stance and remote movement acceptance.
- Which camera wins when an inherited first-person preset competes with the base camera is
  unverified. Open: complete camera activation acceptance.

See [gameplay/session ownership](docs/architecture/gameplay-session.md), [effective movement
speed](docs/reference/effective-movement-speed.md) and [camera behavior](docs/reference/camera.md).

## Phase 4 — Entities and equipment

Implemented: actor rigs, Molang, controllers, attachables and pose evaluation, with client
presentation and rendering.

Crowds and mobs:

- Texture and instance budgets drop whole far actors on overflow. Open: hardware crowd captures,
  full temporal/visual and overlapping-player visual qualification, and rendered and live
  performance qualification of body composition.
- Open: matched snow-golem [arm geometry](docs/reference/snow-golem-rendering.md), turning, lighting
  and depth qualification, and ocelots' moving-state visuals (captures confirm the sitting pose).
- Burning tint: the controller's fire colour or the default pulse, after damage and before the
  overlay; never on thrown tridents, worn armor or held items. Incomplete: charged blazes, magma
  cubes, shulker bullets and wither skulls follow the plain burning flag where native overrides it,
  and the first-person arm stays untinted while burning. Open: matched retail captures. The tint
  does not follow the combat animation setting.

Equipment and attachables:

- Armor trims: an icon's own `icon_trim` mask (an item atlas key) is not resolved, so such icons
  stay plain, and icon palettes outside `textures/trims/` are not retained by the pack catalog.
  Open: full native trim visual qualification.
- Multi-pass body equipment and matched native visual qualification remain incomplete.
- Baby armor: the exact native baby selection rule, how native pack layers order several definitions
  of one item, and native visual qualification remain unverified.
- Block headgear: scale, vertical placement and held pumpkin orientation need native visual
  qualification; player previews other than inventory and HUD are incomplete.
- Villager profession layers: the pinned brim provisionally uses the sibling zombie model's bind;
  its native villager default is unverified. Open: matched native captures, masked-material MSAA
  edges, single-texture masked material parity and independent server-pack sampler overrides.
- Texture-only spears and tridents draw as native item sprites in both animation styles, unverified
  against native.
- Script-based helmet inference is provisional and recognizes specific head/hand branch names. Open:
  general slot inference and rendered qualification. Armor that names a slot other than the one it
  is placed in stays hidden, unverified against native.
- Confirmed incomplete: a held or worn bone binding reads only the item slot and perspective; one
  that reads anything else follows the slot's own bone. When a binding names a bone the owner lacks,
  native leaves the bone unbound; as a Cinnabar fallback, a root stays on the hand or body and a
  nested bone can still match by its own name. Unverified: worn models, and bindings to an owner
  bone other than the slot's, have no retail side-by-side comparison.
- Confirmed gap: the UI player preview paints worn attachables onto armor boxes instead of drawing
  their own models.
- Confirmed incomplete: a pack's attachable art is decoded at join, while native queues each texture
  when first requested, with no native count limit found. Art past Cinnabar's 1 GiB per-pack ceiling
  is counted, logged and left out until deferred loading exists.
- Molang constants support packed property arithmetic through 2^24 in magnitude. The literal
  limit beyond that range and matched retail behavior remain unverified.
- Native's animation schema skips only an unmatched member; matching that for members other than
  timeline keys is incomplete.
- Render controllers, incomplete: when only non-body models pass, the player still draws its skin
  body, while native draws no default body; a player's body layer draws before controller models
  listed ahead of it, unlike native list order where a blended model overlaps the body; other
  entities choose their primary rig controller at compilation; the UI paperdoll draws only the
  body. How native substitutes a skin's model for controllers other than the body is unverified, and
  version-matched in-game acceptance is missing.
- Pack models in first person, incomplete: a held model draws at most 16 render controllers per hand
  (`HELD_OVERLAY_LAYERS`), further ones being logged and left out, and the native limit is
  unverified. Arms, and the first layer of a shield with a banner, ignore their controller's
  material and colour. The player's skin on a pack's own model is not drawn. Under a shader pack, a
  hand with pack models draws natively, without the pack's hand programs. There is no retail
  side-by-side comparison of these models, their controllers or a line cast from a pack's rod.

- [ ] `P4.3-RIGS` — Close bounded asset admission, Molang/controllers, protocol-driven poses,
  skeletal rendering and distinct tick/frame interpolation with native evidence.
  - Incomplete: the 65,536-symbol bound on an entity catalog (`MAX_ENTITY_ASSET_SYMBOLS`) is
    provisional and not checked against native behavior. A pack stack past it can lose its whole
    entity catalog.
  - Under the [three animation tiers](crates/actor-animation/src/render_frame/schedule/lod.rs),
    fixed ticks still evaluate every animated rig, and the optional Java pose path is not paced.
    Open: full rig history and full rendered and hardware qualification of animation publication.
    The visual cadence and frame time of a live crowded lobby are unverified.
  - `poly_mesh`: the rig's vertex capacity skips a mesh that would pass it. No native limit was
    found in parse or compile, so that capacity is unverified parity work, as are the quad split
    diagonal, any native tessellator limit, and native behaviour on 1.26.60 and later (read only on
    26.30 and 1.26.50.26).
  - Conflicting duplicate animation definitions keep drawable geometry in a rest-pose fallback,
    which is not established native behavior. Turtle animation (its two `move` controllers differ)
    and duplicate-definition precedence are incomplete, because native file load order is
    unverified.
  - Local leg cycles, open: captures of the held-jump and hurt stride scales and of platforms other
    than Linux, matched native qualification, and whether a standing mob's turn moves its legs.
  - Held-item dip: Bedrock 1.12 dips on durability loss; latest Bedrock does so only for shields.
    Open: rendered comparison, 1.12's dip on a count change, and map and firework-star tags, compared
    whole here.
  - Missing animation roots and unsupported root weights: native error-handling parity and
    confirmation against the reported server pack are incomplete, with no live replay.
  - Shulkers: attach-position snapping, peek-dependent collision bounds and a rendered comparison
    against the vanilla client remain incomplete.
  - Open: rendered qualification of server-modified skins, including standard 64-pixel appearances,
    and matched post-change in-game qualification of received skin transparency.
  - Incomplete, with no matched retail comparison: every reference to an animation controller shares
    one state (native: one each), and a tick chains up to `MAX_CONTROLLER_TRANSITIONS_PER_TICK`
    transitions until it re-enters a state (native: at most one per frame).
  - Effects animations schedule, incomplete, with no matched retail comparison of the
    [offscreen flags, start delays and event order](docs/reference/actor-animation-clocks.md#start-delays-and-scheduled-effects):
    `loop_delay` is ignored; a start delay runs on while its animation has no weight (native: pauses);
    times fall on ticks (native: frames), scripts run before particles and sounds (native: after), and
    a loop plays at most `MAX_CLIP_RESTARTS_PER_TICK` restarts a tick; offscreen flags read queries and
    variables as zero (native: evaluated live). Timeline commands and entity events are skipped. Held
    and worn models play no sounds or particles, and neither do vanilla's own animations and
    controllers unless a pack ships them. An entity no pack changes takes effect names from every
    vanilla version of it, not just the loaded one.
  - The equipped-item tag query reads custom session tags for both hands. Other equipment
    slots and comparison with retail on server-defined items remain open.
  - The graphics-mode, pack-setting and bone-orientation queries read their idle zero: there are no
    pack settings or bone transform readback yet. Loop-heavy scripts, rigs exceeding the shared
    world budget and hardware frame-work acceptance are incomplete. The large-script per-actor
    allowance is unverified against version-matched Bedrock behavior.
  - The slim skin's left leg drops the fetched geometry's mirror; public copies disagree on this
    flag, and the target version's own `skin_packs/vanilla/geometry.json` is unverified.
  - Endermen's carried block: its hurt overlay, per-layer material, tint and invisible-carrier
    behavior are unverified. Snow golem pumpkins: hurt overlay, invisible-carrier behavior and which
    part they read under a controller's alternate geometry are unverified.
  - Minecart display blocks: their three-quarter block scale and pixel-offset placement are
    provisional. Incomplete: exact native transforms, directional default states, overlays,
    invisibility and slope/curve alignment.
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
  - The item registry preserves both namespaced and unqualified component tags as sent.
    Retail handling of unqualified names and the tag count and byte limits remains unverified.
  - Server-defined flat items: retail items flagged component based still take the retail path (same
    rest pose, different swing). Offset items ignore the options-gated view bob and any use
    animation other than eating and drinking, and the inventory player preview ignores declared
    tables. Unverified: winding under negative scales, and the field-by-field defaults for a partial
    component and network arrival of a string value, which are inferred from the component loader.
  - Shields: custom model-part trees, glint shading, third-person shield idle poses, blocked-hit
    feedback and broader visual acceptance remain incomplete.
  - Dropped items: spike icon faces, other drop classes, native poses and transforms, lighting,
    tint, animation and per-stack model state remain incomplete.
  - Incomplete: lecterns' held pose comparisons; held heads' native hand pose, scale, inventory
    preview and fitting, camera, sizing, mob poses and resource-pack geometry acceptance; copper
    golem statues' stack poses, eye lighting and native hand transforms.
  - Maps: moving-camera map-wall qualification, overflow beyond the atlas texture-side budget,
    native pixel comparisons, custom-paper transparency, narrow-aspect placement, decorations,
    explorer overlays, nondefault inventory icon variants and third-person map presentation remain
    incomplete.
- [ ] Close pickup sound and copied-item flight across immediate server removal with a
  version-matched rendered comparison.
- [ ] Close custom block-item texture resolution, non-cube shapes, tinting, animation and matched
  inventory/held-item presentation, including the remaining special shapes.
  - Framed items: native's shape-specific framed scales and turns and data-driven block display
    transforms remain incomplete.
  - A later mid-session item registry drops custom block items derived from StartGame's `block_id`;
    whether native does is unverified. The held rotation of versioned full-block geometry is
    inferred from the placed geometry, not a native carried-block comparison.
  - Custom blocks with server placing handlers are left to the server's updates. Matched native
    packet and rendered comparisons are incomplete.
  - A held repeat that fails locally sends at most one use per clicked block and face per tick;
    native's per-target count of failed held uses is incomplete and unverified.
  - Whether native grants build intention to custom stairs, slabs or other partial shapes is
    incomplete and unverified, so they keep following the aim ray.
  - A held block state with no prepared art, such as a turned log or a facing stairs, holds its
    item's base block, an incomplete approximation of native's exact state.
  - Dropped eyeblossoms and pitcher plants remain incomplete. Dried ghast tentacles draw with body
    art when held or dropped, because the shared block item sheet has six tiles. Small-dripleaf
    bitmap bounds still clip the overhanging left leaf tip.
  - Decoding legacy states without a retained block is incomplete.
  - Open acceptance: held stairs, slabs, carpets, trapdoors, buttons, pressure plates, fences,
    walls, fence gates and glass panes; animated carried materials and broader animated items;
    matched shaped and special models; cache-pressure captures and frame pose comparisons; held
    lighting and shapes; large catalogs; shared cube silhouettes and texture coordinates; the pack's
    diagnostic artwork fallbacks; decorated pot pose and tint; and broader GUI coverage.
  - The hotbar catalog comparison still has open shape, artwork and item-variant differences;
    animated dials and glint require phase-matched acceptance. Partial emissive faces and
    emissive-cube census entries marked incomplete need acceptance.
- [ ] Inherit every base-game image that server `item_texture.json` entries name without shipping
  it. Session icons fall back to the world carrier's terrain layer only when it is an exact copy of
  the source image: an untinted image of exactly one 16x16 tile. Larger and animated block images,
  carried-only textures such as `textures/blocks/barrier` and the `*_carried` leaves, and UI images
  draw no icon until base images are kept at source resolution by path.
- [ ] Draw an inventory icon for structure voids, the remaining pinned registry item without one.
  Copper golem statue item pose metadata is incomplete. Variant indices of 1.26.50 legacy icon rows
  (poplar boats, cushions) follow the atlas order, unconfirmed against that client. Registry blocks
  without a named item (nether reactor core, double slabs, wall signs) draw their implicit block
  item from the first canonical state; vanilla uses the block's default state, not yet compared per
  block.
  A custom block's declared `minecraft:icon` has no matched held-item capture, and drawing the
  block when that icon's image is unavailable is unverified.

Cosmetics:

- Cloth, open: self-collision, world collision, allocation-free fabric and preview particles, GPU
  animation playback and hardware performance qualification.
- Ground-following pets, open: broader terrain acceptance, swimming, flight, animation-triggered
  effects and performance qualification.
- Ground effects, incomplete: exact foot-pose timing and broader terrain and remote runtime
  acceptance.
- Paid selections, open: production rollout qualification.
- Paper-doll emitters, open: catalog-wide, in-world interaction and performance qualification.

Name tags:

- Open: in-world visual and matched rendered-frame qualification of placement, budgets, colour
  composition and depth testing.
- Background opacity is checked headless on Windows only, at 1280×720 and scale 1; other platforms
  and display scales are unverified.

Particles and actor events:

- Open: legacy emission, matched rendered-frame qualification of lingering clouds and legacy
  LevelEvent selectors, matched post-change dust-trail and spell-rainbow frames, and broader
  particle visual qualification.
- Open: matched redstone-ring/trail and white-cloud [particle
  material](docs/reference/particle-materials.md) frames, and matched native captures of animal-feed
  crumbs and remote drinking.
- Actor event 60 after a baby is fed draws the crop-growth effect. This is provisional and
  incomplete: the choice rests on pmmp's protocol description, and the native effect, origin, count
  and any repetition need a version-matched vanilla capture. BDS sends no event 76 when a fed or
  event-driven baby grows up, so that event draws nothing.

Actor materials:

- Generated declaration states cover the pinned entity material vocabulary except cushion, which
  keeps provisional rounding until its declaration is available. These states are provisional (older
  declaration, current behaviour unverified). Open: current shader and rendered-frame qualification.
  The collar dye weights that emissive masks and the `cat` material carry are unverified.
- Frames with Equal-depth actor overlays keep actors on native rendering. Applying the generated
  states of paired dissolve materials to held and worn presentations remains incomplete.
- Of two entity layers at one depth the first stays, unless the material accepts an equal depth.
  Unverified against native side by side: a shielded wither, whose blue shield layer this drops, and
  flat planes drawn without culling, such as the sniffer's. Incomplete: the first-person hand keeps
  the old rule, where a later layer covers an earlier one at the same depth.
- Per-bone selector admission and in-world qualification remain incomplete. The samples omit the
  iron golem's body controller; it is completed from the pack's default controller until a pinned
  pack defines it.

Item-use presentation:

- Tridents, incomplete: the loyalty rope's native material, a pack-renamed `loyalty_rope` texture,
  the native trident material and light sample point, pole-only bone selection and abstract-arrow
  motion seeding.
- Brushes: the 200-tick use duration is observed on BDS 1.26.61.1; its native registration is
  unverified. The native first-person brush sweep (its translations, tilt, time divisor and angle
  offset are unread) and a server-flag start of a brush taking its use duration remain incomplete.
- The native `variable.is_holding_spyglass` and `variable.is_tooting_goat_horn` flags remain
  incomplete; their items' use-animation registration is unread.

Remaining qualification includes attachables and custom item models, action/use timing, projectile
interpolation and shake, sleep/mount poses, name tags (including over oversized server cosmetics),
capes, shadows, particles and equipment materials. Preserve the accepted deviations in
[AGENTS.md](AGENTS.md). The Latest Bedrock animation option still needs a same-scenario retail
comparison of its swings, hurt overlay, worn materials, glint, bob and tilt. Both Bedrock options'
hand sway and airborne hand tilt also lack one.

See [actor animation clocks](docs/reference/actor-animation-clocks.md), [projectile
rendering](docs/projectile-rendering.md), [spawn-egg
icons](docs/reference/retail-villager-eggs.md) and [presentation
ownership](docs/architecture/client-presentation.md).

## Phase 5 — Interaction, inventory and UI

Implemented: chat, HUD and scoreboard state, UI runtime and server forms, inventory prediction and
crafting, and menus and settings.

Inventory sessions:

- Entity-backed storage closes beyond 11.5 blocks from its actor, confirmed live for the Hive shop
  on Windows. The interaction association, native distance, tick timing and missing-entity behavior
  are unverified.
- Virtual containers: native close-handshake causes, duplicate-session handling and live server
  qualification are unverified.
- Multi-action requests: a pinned Gophertunnel wire check covers partial moves only. Open: gather
  wire evidence and live shift-move, gather and follow-up drop qualification.
- A version-matched retail equip packet comparison for built-in armor remains unverified.
- Items with unreadable user data keep their identity and count without it. A retail comparison,
  including of the data sent back for them, remains unverified.
- Stack merging ignores block runtime IDs. Incomplete: vanilla keeps a few block items, such as
  slabs and leaves, apart by block data, while Cinnabar separates them only by metadata. A
  version-matched retail packet comparison remains open.
- Creative group heads (named groups of several items with a registered icon) and tab order have no
  matched retail capture.

Chat and HUD text:

- Managed Chat, incomplete: signature verification, room visibility, matched filter behavior,
  signing outbound chat on a managed session, and dropping legacy Text chat there as vanilla does.
  Sending still uses authored Text packets.
- Version-matched native scroll acceptance for open chat remains unverified.
- Popups, incomplete: the `ItemText` HUD element gate, the native popup and item-name background
  for server HUDs, matched native popup lifetime, selected-item precedence and simultaneous
  HUD-frame qualification.
- Action-bar and tip text: HUD binding state across a mid-session pack reload has no matched retail
  comparison. Open: matched native controller timing and rendered server HUD qualification.
- OS Alt-Tab acceptance of mouse recapture on macOS, Windows and Linux remains incomplete.

- [ ] `P5.1-UI` — Close pack-driven UI, bounded text/draw work, formatting, scaling, safe areas,
  focus/navigation and keyboard/mouse/controller/touch acceptance. Prove stable retained resources
  and correct supported DPI/aspect behavior.
  - Deferred bindings preserve JSON float variables. Comparison with retail and the byte
    limit after variable substitution remain open.
  - Open: broader text acceptance and matched native frames for [sliced
    backgrounds](docs/reference/ui-sprite-seams.md). In-game comparisons confirm the HUD seam fix
    and oversized bitmap glyph placement.
  - Glyph sheets: vanilla draws exact sixteenths of an uneven sheet, so drawn cells can shift by
    less than the leftover pixels. Matching that sampling and a native comparison are incomplete.
  - Glyph limits, logged and incomplete parity: a frame needing more glyphs than two 1024² atlases
    hold leaves some out; cells past two 4096² source pages, or over 1022 pixels, are left out; each
    bitmap font keeps at most 64 MiB of cropped RGBA pixels and loses every later cell; files are
    capped at 16 MiB. In browsers one large sheet, or the final packing, is a single uninterrupted
    step, and the font merge at install stays on the main thread. Unverified: `join_part_timing`
    with real server packs, compiled test results, frame captures, phone and browser memory, a
    matched native width and placement comparison, and loading-completion timing against retail
    Bedrock.
  - Closed-inventory preparation, incomplete: browser preparation and hardware warmup and first-open
    qualification.
  - Retail comparisons remain unverified for multi-pack UI document stacks, `$var` expansion in
    child control keys, extreme item counts, resized Aseprite flip-books and render-gated animations
    with slow-loading artwork.
  - Open hardware frame-work acceptance: menus (and their full visuals), packet reactors and card
    grids in mod panels, and tiled images, whose large-collection admission is also incomplete.
  - Play tabs: stopping at the first and last tab is unverified against native, and the bumper hint
    always reads LB / RB rather than the connected controller's own glyph.
  - Menu Cancel: vanilla unassigns duplicates from every row in the layout on both remap and row
    reset, while Cinnabar's other rows can still share a control or refuse the reset. Vanilla's
    handling of a keyboard Menu Cancel inside text boxes is unverified. Open: closing containers
    with a physical controller, compared with vanilla, and cross-platform device acceptance.
  - Off-hand swap, unverified: spectator, dead, mounted, empty hands, touch, controller, `offhand_parity`.
  - Controller cursor in containers, incomplete: the sensitivity and hide-controller-cursor options,
    LT and RT, on-screen text entry and mod overlays have no controller path, and on the item grid's
    empty background X (`clear_hotbar_or_remove_one`) and Y (`container_reset_held`) do nothing with
    the held stack. Unverified against vanilla: the stick deadzone, where the cursor starts, how it
    is layered, splitting by holding A and Y over a cell doing nothing while a stack is held. No
    physical controller or side-by-side capture has been compared.
  - Controller Start: physical controller acceptance and vanilla's handling of a rebound Start are
    unverified.
  - Screen input goes to the scene on top when the frame began. That is Cinnabar's choice: where the
    reference client updates its stack within a frame's input is unverified. Incomplete: routing
    launcher menu input, mod panels, consent and modal input through the scene owner instead of
    their own checks, touch and gamepad device acceptance of the owner, and per-press ordering of
    modifier changes within a frame: an Alt release followed by Ctrl+V within one frame types `v`
    instead of pasting.
  - Open forms resolve again when the last-used device changes, while the reference client appears
    to choose the `$` variables only when it creates or reloads a screen; the retail comparison is
    unverified. `$pocket_screen` stays false because there is no UI profile option, gamepad presses
    still reach form button mappings as keyboard input, and the gameplay router can report a
    connected but idle gamepad while a screen is open.
  - Unverified text limits: Bedrock's NPC text component limit and rawtext depth limit (16 here),
    the per-form expansion budget (`MAX_FORM_TEXT_EXPANSION_BYTES`) and label layout bounds
    (`MAX_LAYOUT_TEXT_BYTES`, `MAX_WRAP_LINES`). Open: extreme structured-text and live
    rendered-form acceptance.
  - Large server images use 32 slots up to 512 pixels and 4 up to 1,024. Vanilla loads each image as
    its own texture, so these bounds are incomplete parity work: a fifth 1,024-pixel image shrinks
    to 512 pixels, large images past the 36 slots shrink to a 256-pixel copy, images with no slot or
    page left are counted, logged and not drawn, and original-image sheets stay resident until the
    pack changes. Slot memory and upload cost on phones and in browsers are unmeasured, and the
    retail comparison is unverified.
- [ ] `P5.2-HUD` — Close received text, titles, actionbar, toasts, survival/status HUD and lifecycle
  behavior without leaking UI-owned input into movement.
  - Locator bar: distance-dependent icons, legacy color selection, XP/anvil/enchanting timing and
    exact projection are provisional and incomplete pending native-reference and rendered-frame
    acceptance. Leaving the player list clears that player's location. Incomplete: a tracked waypoint
    whose actor unloads falls back to the last server-sent position, where vanilla keeps the last
    live one; and a matched retail comparison of players leaving or changing dimension.
  - Vignette: its ambient light reads the sky light at the camera, where vanilla averages the drawn
    chunks that sky light reaches; it fills its control, where vanilla fills the screen; and what
    advances vanilla's sleep value is unverified. These and the retail visual comparison are
    incomplete.
  - Pack cursors in the HUD hide the crosshair when both would draw their art at the same place,
    which the control's size decides and its position does not. Only cursors that title, subtitle or
    action-bar text switches count. Incomplete: Bedrock draws every pack cursor, so an always-on one
    hides the crosshair there but not here, and one whose size moves its art adds a second crosshair
    that Cinnabar does not draw. Retail was compared only with a title-switched cursor of the
    crosshair's size; other sizes, off-center or clipped controls, always-on cursors, and the
    subtitle and action-bar switches are unverified.
  - Open: native [toast audio](docs/reference/toast-audio.md) timing and matched live achievement
    notification acceptance.
  - Input tokens and emoticons: only the 16 Xbox and 3 mouse emoticons are listed, drawn with
    original art beneath pack glyph pages. The code points follow community documentation and are
    unverified against the game's list. Not implemented: other vanilla emoticons, a pack's own
    `font/emoticons.json` (its code-point key is unverified), left-stick direction tokens, the
    light-variant tokens, touch icons (touch still names the keyboard bindings with text) and the
    vanilla key-name table.
  - `font_type: "smooth"` labels, open: live acceptance; sizing has no matched native capture.
  - Label wrapping, trailing newlines and the resulting server-form height: the retail comparison is
    unverified.
  - Label backup faces: for characters a kept face lacks, native draws `?` or a box and replaces
    controls; Cinnabar draws sheet or fallback glyphs and no controls. Shipped faces cover some
    characters the native ones lack. Spaces and line feeds in pack faces, blank sheet cells and the
    edit-box caret are unmatched; container, book and launcher carets count as label text.
  - Paper dolls: sizing the GUI model atlas from its content within the device's texture-layer and
    byte limits is incomplete; on overflow cubes keep thumbnails, held items their sprites, and the
    doll omits flames or an unplaced armor texture. Open: other entity material modes and
    menu-controller layer acceptance.
  - A screen's live player renderer replaces the head's orientation rather than re-evaluating the
    actor with native's overwritten rotations, so Molang that reads the look rotation still sees the
    world's (incomplete). Open: rendered and hardware acceptance of its second palette, and broader
    HUD and hardware frame-work acceptance.
  - Mob effect screen, incomplete: native touch hit-area and toast precedence qualification, the
    opening guard's unidentified player check, close-button hover, list scrolling and target-device
    acceptance.
- [ ] `P5.3-CHAT` — Close history/autocomplete, formatting, bounded UTF-8 editing, clipboard,
  submission prefixes, command editing, rate limits, session/FIFO routing, and third-party
  receive/send and disconnect behavior. Bedrock Chat Input rests completions on the input bar
  through a built-in pack override; vanilla's own grid rule in the full-height
  `chat.auto_complete_panel` is unidentified, so server-restyled chat screens still list completions
  from the top, and vanilla's `...` row for a truncated list is not drawn.
- [ ] `P5.4-SCOREBOARD` — Close objective/score and boss-bar create/update/remove, ordering, display
  positions, styles and stacking alongside titles/actionbar. Only packs that author a `scoreboard`
  control restyle the sidebar; a pack HUD that reuses the row templates without it still gets Java
  rows. A side-by-side retail comparison of pack-restyled sidebars is unverified.
- [ ] `P5.5-INTERACTION-COMBAT-INVENTORY` — Close targeting, mining/cracks, placement/use, combat,
  hotbar selection, stack/network-ID reconciliation and container/crafting prediction,
  acknowledgements, rollback and stale-session behavior.
  - Custom block mining: complex Molang conditions, item-tag scripts and live acceptance remain
    incomplete.
  - `minecraft:digger` speeds: native block tags other than the pickaxe, axe, shovel and hoe
    destructible tags are not carried yet. Unknown native tags and unsupported queries fall back to
    hand mining. The decoder's 256-tag and 256-byte tag bounds are incomplete parity work, as are
    complex legacy aliases, full native tags and general Molang.
  - Item registries: which components win when one identifier repeats with different non-empty
    components is unverified (the later entry is kept), and an identifier repeated under a second ID
    still keeps both IDs.
  - Sword/shears speed rules, effective item durability and live mining acceptance remain
    incomplete.
  - Server-requested swings, incomplete: unknown-source parsing, matched live ordering,
    transport-batch acceptance and effect modifiers on authored item swing durations.
  - Crafting, incomplete: matched native smithing-trim request timing, patterned shield rendering,
    matched input/packet timing and broader workstation, crafting and container acceptance. Repair
    recipes craft nothing locally for undamaged pairs, enchanted or named copies, copies differing
    in metadata and items declaring `minecraft:repairable`, and the predicted result shows no
    durability bar; matched native behavior for these is incomplete.
  - Transfers exceeding the wire action budget still need deferred multi-batch handling; matched
    transfer timing and broad custom-container acceptance remain incomplete.
  - Actor picks: advancing remote actors on elapsed time during local pauses is provisional.
    Incomplete: parity across pauses and resumption, the matched retail comparison of attack-range
    boundary bands, and matched server-box packet acceptance.
  - Attacks: server-driven item cooldowns have no matched retail comparison. Incomplete: vanilla
    reports a held touch miss, refused interaction admission, and comparative combat animation/audio
    latency acceptance.
  - Trading, incomplete: automatic ingredient filling, trader experience, restock and demand-price
    transitions, classic preview rich tooltips, and full item/container acceptance across trading
    layouts.
  - Tooltips: equipment stats lack native captures confirming line order, colour and the knockback
    resistance unit, and native acceptance for each equipment family. Shulker box contents under a
    numeric ID, or a retired name missing from the client's alias table, are left out as unknown;
    the selected-item label does not list contents yet; and a matched retail tooltip capture is
    missing. JSON text-object lore is shown raw, and lore keeps the existing 32-line cap.
    Slot `#hover_text` [lacks](docs/reference/item-display-names.md#hover-text-read-by-server-packs)
    enchantment, attribute and description lines, vanilla rarity and component name colours.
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
    callbacks keep conservative handling. Incomplete: game-rule and property filters, item-tag
    conditions, dynamic group activation, ride eligibility metadata, leash/balloon state and matched
    in-world interaction acceptance.
  - Adventure and Creative edit rules, incomplete: Immutable-world off, border blocks, the refusal
    effect at the block centre, the destroy check's pre-scan block bypass, scanning past unloaded
    cells and live mining acceptance.
  - `minecraft:shooter` items with ammunition entries or `charge_on_draw` remain incomplete. A zero
    use duration on food or drink takes the standard 32-tick consume time, as Hive's custom potions
    need; native handling remains unverified.
  - Fishing, incomplete: the bite's client-side downward hook impulse is not applied, because hooks
    follow server movement without client motion; in-world comparison with a native capture,
    replacement-art line tips, custom attachables and exact cast/retrieve cadence.
  - Planting: matched native and after-fix in-world planting/eating captures are outstanding.
    Solid-surface planting on undeclared blocks and legacy block-name aliases such as `grass` are
    incomplete.
  - Furnaces: broader custom-fuel and matched server acceptance remain incomplete.
- [ ] `P5.6-FORMS` — Close modal/menu/custom form navigation, validation, cancellation and
  responses, including server-pack definitions, structured text, custom controls, scaling and
  image/layout behavior against matched native views.
  - Animated layout: anchored offsets, widget- and pointer-owned controls and everything under them
    stay on the paint path; their layout composition is incomplete. Containers, other generic
    screens, chat, menus and mod surfaces still animate size and offset at paint. Space freed by
    `destroy_at_end` is not given back to its stack. `%cm`/`%sm` and keyword endpoints, complex
    child/sibling dependencies and native-view acceptance are unverified. No retail or matching
    Cinnabar capture exists of the event, loop or render-wait cases, or of an animated server HUD or
    toast.
  - Performance acceptance is open: the `grow_*` and `settled_scroll` cases of the
    `server_form_edits` benchmark have not been run, and animated HUD ticks have no benchmark. While
    a fitting scroll view hides its bar, a frame still places the whole form.
  - Answered forms keep their surface for a provisional 250 ms handoff grace. Open: version-matched
    native timing and visual acceptance.
  - Open: device acceptance of custom form control locks, and embedding server settings controls
    within the settings panel instead of a separate form.
  - NPC dialogue: fallback text is read once when the screen opens rather than following later actor
    data updates, and a dialogue for an unknown or non-NPC actor opens instead of being ignored.
    Incomplete: actor portraits, matched acceptance for larger action lists and touch/console
    behavior.
  - Cyclers, page indicators and tooltip triggers have no matched retail capture yet. An on-screen
    button's `global`-scope press reaches only cyclers; vanilla feeds it back to every control.
  - Command blocks, incomplete: the minecart command block editor, command autocomplete, the paste
    button (Ctrl+V pastes), Ctrl+A selecting its text, the profanity filter on shown text, the
    unicode-to-ASCII command input map, moving focus to the box on maximize and the gamepad-only
    close-button layout. Whether the native clipboard route adds a limit below the edit box's
    capacity was not read.
  - Data-driven UI stores are provisional and incomplete: the variable naming, index spelling,
    stale-counter rule and removal scope are unverified against the 1.26.70 client, and a removal
    naming a prefix, such as a whole screen instance, is rejected. Also incomplete: panel geometry,
    Escape closing, message-box layout, images, gamepad and touch input, pack-defined DDUI screens,
    reloads and a matched native capture.
  - URL images, incomplete: UI-atlas residency, replacement invalidation, and image admission and
    download-deadline parity.
- [ ] `P5.7-PARITY-PERF` — Qualify combined chat, scoreboard, boss bars, inventory and forms at
  supported scales/aspects and devices, with bounded memory and stable frame work.
  - Recipe-book record and memory limits remain provisional pending comparison with matching Bedrock
    builds.
  - A container screen whose scroll content fits still lays out in full on each change. Open:
    hardware frame captures of drag splits.
  - Open: a retail comparison of reopened panels, and first-open and repeated-open hardware timing
    and combined-screen acceptance.
- [ ] `P5.8-SETTINGS` — Close menu, control, video and persistence acceptance. Open for native
  parity beyond desktop wiring: language-specific scale dialogs, safe-zone handling,
  service-controlled spacing and touch/console behavior.
  - Interrupted fullscreen entry: X11 reports the request before the window manager applies it, so
    its settle confirmation is incomplete. Open: native compositor failure acceptance.
  - Storage: localized pack names use the English pack fallback. Open: live Windows input and
    matched native storage acceptance.
  - Open: desktop live input acceptance of Video tabs, settings search, favorites and individual
    resets.
  - Social → Chat: full live mention and live input acceptance are incomplete. Emote filtering and
    narration are unavailable and store preferences only. Font size 5–20/default 10 and spacing
    0–100/default 0 are provisional host ranges, without confirmed native defaults.
  - Social → Discord: live Discord desktop acceptance and native settings parity are incomplete.

Inherited interaction acceptance also covers full item identity and use phases, replacement/deferred
releases, mounted inventory, sign filtering/length/structured text, native emote
admission/cancellation/timing, overlapping dimension/respawn loading screens on live servers and
other devices, and server-authored chat hover/input behavior. Keep native input state independent of
custom emote playback and presentation-only changes.

Open: live acceptance of chat name clicks, inventory opening, typing and history together.

Ordered desktop interactions need live input and overload-timing acceptance, global camera-sampling
qualification, other input modes and device-specific chords. Incomplete for block picks: exact
1.26.50 confirmation, the touch-option input remap and live client/server reach captures. The
bounded burst/neutrality recovery policy is provisional.

Matching the complete native packet order of coalesced hotbar announcements and same-frame hand
actions is incomplete. Confirmed gap: a press during an accepted item release still expires. A
queued attack press takes the newer slot; native's order for that case and its mouse-wheel path are
unverified.

### Held block placement

The [held-placement reference](docs/reference/held-block-placement.md) lists the incomplete scope.
Open: live native-client and wider placement acceptance.

- Boat and raft use takes the liquid hit unless a block with a verified local use is hit first.
  Incomplete: other uses that depend on the held item or block state, such as a cauldron or dry
  ground seen through water by a boat, still go to the liquid. Native also predicts a successful
  boat use.
- Direction/face/intercept retention, repeat timing and reset behavior across slot/item changes,
  unavailable selection and deferred presses still need confirmation.
- Unpredicted item-specific uses other than crop attempts stay suspended to preserve success timing.
  Incomplete: bucket repeat eligibility and prediction of item-specific uses on blocks.

See [inventory ownership](docs/architecture/inventory.md), [launcher/UI
ownership](docs/architecture/launcher-ui.md), [OreUI](docs/oreui.md) and [desktop settings
evidence](docs/evidence/desktop-video-settings.md).

## Phase 6 — Online product surface

Open: complete acceptance of authenticated server/Realm/friend-world joins, transfers,
reconnect/disconnect, account switching, presence, invites and required-pack failures. Preserve
transport/session identity.

NetherNet:

- NetherNet is the only transport. A server without HTTP signaling reads offline and cannot be joined,
  and a gathering assigned `DEFAULT` (RakNet) is refused. Unverified against retail: addressed-server
  joins and the handling of `DEFAULT`.
- A refused relay config request, or one past the unverified 10 s implementation bound, leaves a
  join on local ICE candidates.
- Confirmed gap: Cinnabar drops the relay config's TURN URL and never relays a join, while vanilla
  can relay when no direct path exists. The `lunar-bedrock/turn/v6` fork's 300 Try Alternate
  handling is unverified against live Xbox TURN allocation. Realm, friend and raw NetherNet joins
  likewise keep only their signaling's STUN URLs. Open: NAT and relay-only join acceptance.
- The 5 MiB SCTP receive window comes from libwebrtc source and BDS's dcsctp build; the client
  binary's window is unverified.
- Host candidates: a STUN family that resolves the server but cannot reach it still holds the offer
  for pion's 5 s timeout. Confirmed gaps: deprecated IPv6 addresses are still gathered, and
  vanilla's cap on IPv6 networks per session is not applied because its configured value is
  unverified. Also unverified: a version-matched comparison with the host candidates a retail client
  offers, the Windows client's adapter rule, and vanilla's server-reflexive gathering and offer
  timing.
- Open: displayed-frame and reference-hardware leave latency (`CINNABAR_LEAVE`), live server latency
  impact and the complete transfer acceptance matrix.

Realm membership: the leave endpoint follows community references, not a native capture. Incomplete:
live remote acceptance and leave, pending-invitation acceptance, subscription creation, multiplayer
permission admission, service-specific errors, the native confirm popup's button labels, and OreUI
placement parity for Leave.

Server packs and featured servers:

- Declared archive sizes have no fixed quota. Local imports, decompression, UI/text expansion,
  language memory and other admission limits need version-matched verification. Pack JSON whose
  value tree could need more than 1 GiB is refused before parsing; that memory bound is an
  unverified limit.
- On protocol 2259, a signed-in headless client joined Lifeboat from the featured catalog and
  rendered its first world frame. Retail packet bodies and timing are unverified.
- Open: complete featured-server, menu, gameplay and pack-content acceptance. Large-pack preparation
  can be slow or fail, and sparse startup terrain can leave loading open. Also open: native runtime
  and device acceptance for larger subpack lists, explicit subscriber limits, and large-content live
  and performance acceptance.
- Incomplete: the matching Gophertunnel transfer change for advertised pack identity and broader
  live acceptance.
- Provisional: an active global pack with an unencrypted server pack's UUID and version is read in its
  place. The core still downloads the server's copy unless an installed one, active or not, also
  matches its size. The retail comparison is missing.

Java Edition resource pack import (`java-resource-pack`) has no vanilla counterpart. Translation
holds at most 1 GiB of pixels, an implementation bound.

- Compass and clock strips under the Java item name in a Bedrock pack are a provisional
  approximation and close no parity gate.
- No pinned Java source checks the Java side of the name tables and flipbook list.
- Incomplete: dye-masked TGA targets (leather armour and items, firework charges), whose alpha
  encoding has no Java equivalent, Java animation metadata, models, block states, fonts, sounds,
  languages, entity and GUI textures beyond armour and the HUD, and OptiFine features other than the
  overworld sky are ignored. Open: import from Java launcher folders and live rendering acceptance
  with real Java packs.

Cosmetics need live authenticated multi-account acceptance, catalog/motion envelope coverage,
supported slot/ownership enforcement, player-preview acceptance and hardware qualification. Payments
and moderation are incomplete; rollout must respect API/client compatibility.

## Phase 7 — Local worlds

All player local worlds use BDS; see [local worlds](docs/local-worlds.md). Existing Dragonfly saves
stay listed but cannot be opened or converted, and Android export is unavailable. Qualify creation,
offline play, reload, import, persistence and hosting/session teardown across supported platforms;
this does not establish full vanilla world-generation parity.

- World options persist through generated server properties, level data and live console commands.
  Console write success does not confirm the server applied the player mode. Incomplete: experiment
  configuration, hardcore, flat presets, Education Edition, operator status for a signed-out or
  offline-fallback host, the in-game Personal Game Mode and Multiplayer section, native settings
  parity, and live acceptance of every option on supported platforms.
- World packs install, reorder and come off from Create World and Edit world. Incomplete: a notice
  for a dependency the file lacks, and picks made while creating a world on Android. The size and
  entry limits on pack files are guards of ours, not known vanilla limits. Unverified: delivery of
  a world's resource packs to the local client, and retail's handling of nested add-on archives,
  pack dependencies and list order, which needs a version-matched comparison.
- The offline Android join report still lacks a reproduced failure or session log.
- Confirmed gap: without a non-loopback network interface native BDS offers no NetherNet route, so
  offline play fails with an explanation instead of connecting. Android's translated runtime
  supplies a loopback route.
- Open: player-data continuity between account-backed and local identities, offline and lifecycle
  acceptance in the full APK, physical-phone retesting, battery cost, startup profiling and the
  ten-second join target.

## Phase 8 — Audio, polish and packaging

Qualify audio admission, spatial playback, music and lifecycle behavior on supported platforms.
Missing source music/ambience requires lawful local input or the documented fallback.

Audio:

- [Output recovery](docs/reference/audio-output-recovery.md) is confirmed on the affected ALSA
  machine; the initial backend failure cause is unknown. The polling cadence and the three-second
  outage threshold are provisional. Incomplete: native switch timing, live Bluetooth/platform
  acceptance, and live acceptance with a real unavailable output and of the [troubleshooting
  guide](docs/audio-troubleshooting.md)'s per-distribution steps.
- Confirmed gaps in OreUI interface sound: the drawer open and close sounds, hardcore toggle sounds
  and the uneventful-navigation reject. A gamepad button aliased to a control and a held touch's
  release are unverified, and touch on a server list section sounds at once instead of after the
  resting delay. Open: audible capture of these clicks.
- Whether jukebox records pass the 16-block start gate is unverified.
- Incomplete: [overall audio admission budgets](docs/reference/audio-polyphony.md), native voice
  stealing, matched server-melody listening, comparative combat sound latency, server-pack
  prewarming and physical output latency.
- Attack sounds: damage prediction counts the held item and its enchantments as zero, so Weakness II
  or stronger with a weapon is incomplete. Custom `minecraft:swing_sounds` overrides and critical
  hits on non-mob ordinary actors such as leash knots remain incomplete.
- Per-permutation block sound components and native qualification of the unnamed-block stone
  fallback remain incomplete.

Complete clean-install, first-run asset preparation, update/install recovery, startup and crash
diagnostics, packaging and platform acceptance. Packaging builds reject `--freecam` and
`--auto-fly`, which need developer-control or acceptance support.

First run and updates:

- Open: packaged upgrade and rollback acceptance of source-pack reuse, and packaged channel-switch
  and downgrade acceptance on macOS, Linux and Windows.
- Windows MSI updates still prepare carriers at launch, not in the background like staged macOS and
  AppDir updates. Open: packaged update acceptance and frame-time captures of a game running beside
  the background build.
- Writable AppImages and extracted AppDirs, open: packaged update and rollback acceptance on a
  desktop, and end-to-end acceptance of installing a retained manual download into an existing
  AppDir.
- Open: clean-install and displayed-frame acceptance of the Raspberry Pi ARM64 AppImage across
  supported Pi models.
- Open for the Linux x86-64 Flatpak: clean-install, login, rendering, local-world, import, Discord
  integration and update acceptance inside the sandbox, and a stable-release Flathub submission.

Ownership gate: packaged launches need one passing proof source: a store install checked every
launch, or a Microsoft account signed in through Cinnabar's own app (`CINNABAR_MSA_CLIENT_ID`),
whose pass lasts 30 days and is revoked only after two not-owned answers a day apart.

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

- Bootstrap windows' platform-preferred graphics API, open: affected Intel driver and dual-GPU
  acceptance.
- Android startup, resume and terrain rendering on physical devices remain unverified. On a Xiaomi
  Pad 6, recheck that the depth-writing liquid pipeline compiles at startup and water renders in a
  world.
- Adreno GLES skips robust buffer access to avoid a driver link assertion, and the wgpu GLES backend
  emits no shader bounds checks, so an out-of-range buffer index in vertex pulling or a shader pack
  is undefined behavior. Verify GLES startup and water and lava rendering on the device that
  reported it. The EGL backend can panic after a failed swap or when another thread holds its
  context past 6 s.
- Android Auto's switch to GLES after a crash while world pipelines compile behind the menu is
  unverified on phones: a Vulkan driver crash there, then closing the app and a low-memory kill
  during loading, neither of which should switch. Android 8 to 10 report no exit cause, so two
  unfinished startups in a row select GLES there; verify those too.
- Opt-in Windows OpenGL is unverified on hardware, both presentation and in-world. [Linux
  OpenGL](https://github.com/cinnabar-mc/cinnabar/issues/3345) needs window surface recovery.
- Particle atlas tile update retries, open: low-memory desktop GPU acceptance.
- Open: native Windows startup, update and crash-restart acceptance, including device-loss recovery
  on affected hardware.

Launch feedback:

- Native launch latency and the first ten frames' hitch budgets still need hardware acceptance.
- Android first-run setup is confirmed only by a scripted emulator fixture. Interface and renderer
  preparation and the first frame still run while the UI thread waits on the game thread, and
  Android reports the app as not responding after 5 s. Pending: moving them out of that wait, a
  clean-install run with real downloads on a phone, and low-end-phone and broader device acceptance.
- Known setup issue: a setup activity waiting on the player at the consent or ownership prompt holds
  the process-wide setup lock, so a second setup activity opened in another task stays on its
  startup screen until the first is closed.

Input devices:

- Open: physical Xbox controller acceptance on macOS, including gameplay input.
- Android gameplay asks for pointer capture from both the mobile input plugin and the hybrid path;
  merge them into one requester and remove the unreachable activity mouse forwarding. Incomplete:
  device acceptance with Bluetooth and USB mice and keyboards and Xbox, PlayStation and generic
  controllers, and controllers whose right stick uses `AXIS_RX`/`AXIS_RY`.
- iOS device acceptance is incomplete, including mouse delta and scroll directions and scales,
  pointer-touch deduplication, Enter handling in focused text fields, and micro-profile controllers.

## Experimental hosts and extensions

Browser/Android implementation and CI checks do not close their join, pack, transfer/reconnect,
input/UI, audio, memory or hardware-performance acceptance. Keep browser gesture activation and
background work within the host's event-loop rules.

Android GPU and driver acceptance:

- GPU error, exit and tombstone reports do not establish the cause of device-loss reports. Capture
  on an affected Adreno 730 is unverified.
- Adreno 660 startup is confirmed. Open: broader Android rendering acceptance, and a reduced failing
  shader and affected-device acceptance for Qualcomm compiler startup faults.
- Proprietary Adreno: one device lock serializes pipeline and shader-module creation, because
  v0.1.29 to v0.1.31 tombstones show two threads in its compiler. Builds with it still stop on
  Adreno 619, 735 and 740 (drivers dated July to November 2025) shortly after the first menu frame.
  Qualcomm's and Arm's proprietary drivers now get SPIR-V 1.3 without `OpCopyLogical`. No affected
  phone has confirmed either change, so Adreno startup acceptance is incomplete.
- Mali and PowerVR cull terrain on the CPU (the compute cull lost the device on a tested Mali
  phone), serialize pipeline creation (Galaxy A04 / PowerVR GE8320 tombstone) and use no bools in
  terrain structs (Arm's r51p0 offline compiler faults). Neither family's phones have confirmed
  these workarounds; they and target-device visual acceptance are incomplete.
- Mali-G57, Mali-G78, Mali-G715 and PowerVR DXT fixture pipelines failed to compile before completed
  frames. Open: physical-device validation of the shader-translation fixes.
- Proprietary Adreno Vulkan drivers use direct terrain draws, because indirect draws produced empty
  frames on Adreno 619 and 750. Both pass the terrain fixtures this way, as does PowerVR GE8320.
- Adreno 650: the batched path's 26.0 fps trails vanilla's 113. Half resolution measures 52.7 fps,
  so parity needs cheaper terrain shading and fixed passes, not another submission change. Which
  shader feature dominates is unverified ([evidence](docs/evidence/android-terrain-draw-path.md)).
- The compact four-storage-buffer terrain table still needs paging when its combined sources exceed
  one storage binding.
- Incomplete across physical devices: full-app terrain streaming, shader-pack compatibility and
  fallback performance acceptance.

Windows adapters:

- Intel DX12 drivers older than the `24.x` branch use direct terrain draws and FXC, a version bound
  from one HD Graphics 520 report. Direct drawing is confirmed on that adapter; automatic FXC
  selection has not run there, and its terrain stays far over the frame budget.
- Auto avoids DX12 on Intel drivers below `31.0.101.3430`, the bound the 1.26.71.1 Windows client
  applies, but ranks a flagged driver ahead of WARP instead of rejecting it and ignores versions it
  cannot read. Auto also avoids Vulkan on NVIDIA drivers below 430, a provisional bound with no
  vanilla counterpart identified. Neither rule has run on affected hardware.
- WARP devices compile with FXC after two Windows 10 players crashed in `d3d10warp.dll` under DXC;
  the rebuild has not run on those machines. GPUs without DX12 or Vulkan drivers, such as Intel HD
  Graphics 4000, have only WARP, far over the frame budget; a hardware path would need a backend the
  renderer does not have.

Android local-world runtime:

- World create, save, stop, reopen, login and spawn pass on an Android 15 VM, including two runs
  with all external interfaces down. Earlier startup aborts leave reliability acceptance open.
  Incomplete: full APK, physical-device, offline lifecycle, performance and 4/16 KB compatibility
  acceptance.
- Legacy and reverse name lookups still use the native resolver, not Android's.
- Open: the exported certificate bundle's effect on service authentication and startup time, the
  unverified ten-second startup and join target, and physical-phone timing, shutdown, storage and
  executable-cache acceptance.

Mobile rendering and system integration:

- Anti-Aliasing changes wait for background pipeline warm-up; pipelines outside it still compile on
  first use. Open: hardware timing of the switch and physical-device and startup-cost qualification.
- Displayed cadence, temperatures and clocks at 90 to 144 Hz are unmeasured on phones. On Mobile,
  Bedrock halves the rendered distance while the top screen shows a menu; that is not implemented
  because terrain drawing does not yet stop at the rendered distance. Bedrock's dynamic resolution
  is unverified outside Vibrant Visuals. Open: physical-phone performance, navigation, cutout and
  gameplay acceptance.
- Open: document-picker device acceptance and skin imports that need a sibling geometry file.
- Mod updates: only the official mod's revision-aware declaration selects releases. Open: live
  published catalogue and reload acceptance.

Touch, controller and text input:

- Bedrock's three touch control modes, unverified and provisional: which action each gesture
  performs on each target, crosshair visibility per mode, the turn threshold's sensitivity factor,
  D-pad axis values and diagonal rule, down diagonals, and sneak and sprint in the classic layout.
  Confirmed gap: the classic D-pad covers the start of bottom-left chat lines.
- HUD status rows beside the utility dropdown span the hotbar's full width; a matched native touch
  frame is outstanding.
- Control resizing is a Cinnabar layout-editor feature with no verified Bedrock size range. The Use
  button's drag threshold and matched-device interaction and packet comparison are unverified. Open:
  the sensitivity curve, movement/action parity, remapping, cutout handling and physical-device
  layout acceptance.
- Controller look, open: the stick dead zone and partial-deflection response, a side-by-side
  comparison with the vanilla client and physical controller acceptance.
- Open: native gesture calibration of finger-drag scrolling and full route/device acceptance.
- Text entry, open: global people lookup, remaining gameplay text entry, Back during gameplay, chat
  IME composition, full composition support and device IME and Back acceptance.
- Android switching between Touch and Keyboard & Mouse, incomplete: phone, tablet and ChromeOS
  acceptance with USB and Bluetooth devices, uncaptured mouse use in menus, and touchpad and stylus
  classification.

iOS ([`docs/ios.md`](docs/ios.md)): menus, sign-in, joining servers and a Java shader pack work on
an iPhone 18 Pro Max (iOS 27).

- The 120 Hz display link, Game Mode and opening the device-code page have no device evidence yet.
  Safe-area insets are not applied, so the Dynamic Island can cover HUD edges, and there is no
  render-scale option for the native 3× drawable.
- Shader-pack compiler faults can terminate the app. Open: device acceptance of the
  background-thread path.
- Unavailable: on-device first-run preparation, native crash capture, clipboard, local worlds and
  mods (no JIT).

Mod host and server experiences:

- Local mods and server experiences need runtime/input isolation, reload/reorder/removal, consent,
  custom screen transitions and media qualification. Incomplete: unmeasured shared blur, element
  blur, route exits and current-world visual integration.
- Dragonfly client-part helper, incomplete: cold-client bundle hosting, generated application Go
  message bindings and live multi-client transfer qualification.
- Packet mods that read world data disable the blob cache on both login legs, and new packet grants
  need a reconnect. Open: live server qualification.
- Server Experience helpers have a restricted launch on Linux only; macOS, Windows and Linux without
  delegated memory and pids controllers refuse it. CPU time stays unbounded where the cpu controller
  is not delegated, and path metadata, inotify and robust-list reads are a known information leak.
  The Linux launch awaits independent security review and the client does not call it, so production
  execution stays closed.
- Mod callback scheduling, incomplete: execution of the new regressions, live overrun recovery,
  suspension pacing and slow-device qualification.
- Block destruction batches: server acceptance and live qualification are unverified.
- Raw input: held lists truncate deterministically at 64 keys, so overflow can differ from native
  gates. Open: live input qualification, and physical-device and multi-platform acceptance of wheel
  observations and chord reservations.
- Open: populated-world interaction and rendering acceptance of action filtering, click caps, local
  weather overrides, actor reach requests and crosshair mining holds.
- Open: hardware frame-cost qualification of client-part block grids and mesh clips, and of the
  headless-captured planet / star-cube rendering.
- [Mod projects](docs/modding/src/appendix/paired-projects.md) (`devtool mod new/build/run`),
  incomplete: full rendered development-loop, complete server-helper delivery and personal-renderer
  port acceptance.
- Server Experience worlds, transfers and actors, incomplete: the shared-ID ship sample, live seat
  positions/link acceptance and mixed-client rendering, client epoch receipt, rendered destination
  readiness, crash recovery and live transfer acceptance. A block container's player-focus range is
  a provisional, incomplete value: native's per-input and per-game-mode ranges are not yet known.
- Cell overlays: text overlays (AE2's monitor amounts) are not implemented.
  Outstanding: headless captures of overlays on the developer client, and vanilla-client
  confirmation that the unknown block entity and hidden palette entries leave the host drawn alone.
- Server policy over personal mods, incomplete: showing the policy and its reason to the player, the
  official mod's use of the lists of modules to turn off, an author command that embeds a mod ID and
  live acceptance against a server.

Mod presentation:

- `render_material` face-coverage rules are verified headless only. Open: pack-reload and
  performance qualification.
- `presentation` capability: tipped-arrow facts report the carried potion's durations until the
  native arrow duration is referenced, and displayed-client acceptance of the presentation
  parameters remains pending.
- Pending: populated-world and displayed-frame acceptance of the mechanics capabilities (sprint and
  sneak intents, control modes, use pulses, view tilt, camera positions, block search, panel pointer
  and wheel).
- Pending: displayed-frame pacing, complete rendering, populated-world and platform acceptance of
  JSON-UI HUD surfaces, text metrics, panel previews, portraits, scroll views and motion
  preferences.
- Disabled crosshair inversion is verified in-world on Linux Vulkan only, with a resource-pack
  cursor; other platforms are unverified.
- Unverified in a displayed client: interactive flight, perspective release, teleport, tilt and
  hurt-view acceptance of packet-extension detached views and camera effects.
- Packet-extension world drawing has headless captures only. Open: actor silhouettes, coloured
  full-block highlights and broad platform / hardware-performance acceptance.
- Pending: executed GPU checks and measured frame-budget acceptance of backdrop and element blur;
  fresh live acceptance of dimension transfers retaining guest memory and HUD surfaces; and executed
  checks and populated-world acceptance of server-day HUD rows.

Experimental Java shader packs (Iris/OptiFine format) ship in every client channel and start Off.

- Terrain expansion needs nine compute storage buffers, so shader packs cannot load on adapters
  limited to eight; reducing that requirement remains open.
- DX12 uses integer-backed fused dot accumulation. Non-finite samples on D3D12 are unchecked,
  because its CI adapter returned NaN for an infinite operand, and subnormal operands are only
  checked up to flushing. Open: hardware DX12 pack acceptance.
- Android can add only `.zip` packs, because folder packs need a folder picker.
- Zero-cost acceptance while Off is incomplete: matched feature-off versus feature-on/no-pack
  startup, frame-time, memory and visual acceptance on hardware Vulkan, Metal and DX12. A
  software-Vulkan pair matches world pixels and GPU allocation totals, but not startup/menu timings
  or menu-preview phases.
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
  expressions using `centerDepthSmooth` beyond float aliases; stage-local type and constant
  resolution, equivalent array declaration matching and isolation from unrelated stage globals for
  shared loose uniforms; and logical value conversion for whole boolean uniform arrays and partially
  indexed rows.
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
- In-game acceptance across packs and platforms is incomplete; Metal is unverified.

In the Java mapping, states Geyser never produces take the closest same-block state and are flagged
approximate; Bedrock-only biomes and blocks stay unmapped. It has no texture names, so the
provisional PBR texture-name table waits for a model-derived source.

Runtime pack compatibility still includes custom texture inheritance/tints, authored geometry and
block/item component behavior beyond the currently supported cases.

Marketplace delivery is implemented; its in-game entry points stay hidden until public launch (see
[marketplace installation](docs/marketplace.md)). An initial website send whose compatibility check
or installation fails after handoff to the library worker is not retried until an account change or
restart. Incomplete: production deployment and real-domain/cross-platform interactive acceptance.

See [Android](docs/android.md), [iOS](docs/ios.md),
[mods](docs/modding/src/appendix/paired-mods.md), [server experiences](docs/server-experiences.md)
and [experience runtime](docs/experience-runtime.md).

## Acceptance and release qualification

The [live-testing guide](docs/agents/live-testing.md) is the single owner of reference hardware,
frame/hitch, streaming, join and capture budgets. Distinguish hidden-window pixel coverage from
displayed-frame pacing and OS input/focus evidence.

Profiling and benchmarks:

- Open: hardware acceptance of stage profiling's native clock accuracy and sampling overhead, and
  full APK and physical-device acceptance of Android's profileable APK.
- The scripted resident-render benchmark can cross backends, culling modes and DX12 compilers; no
  matrix has run on Windows hardware. The `ffa_crowd` scene has no hardware run or nightly job.
  Incomplete: visible-cohort readiness, authoritative streaming routes, GPU source-frame coverage,
  repeated-run confidence intervals, shipping-artifact equivalence and hardware release
  qualification.

Joins, memory and uploads:

- Unmeasured: the join peak on a 16 GB host, rejoin rebuild latency and menu-memory acceptance.
- Menu artwork uses a provisional byte budget of four full artwork atlases. Open: menu route-cycle
  captures of the retention budget, re-decode latency and memory savings.
- Open: worker rig-plan preparation and measured cold arrival latency; cold UI and inventory
  updates, pack reload, and hardware join, reload and frame qualification across the full capture
  matrix.
- Incomplete: real memory-pressure acceptance, recovery of Bevy-owned view targets, and discrete-GPU
  memory placement, pressure recovery and frame-pacing qualification of terrain arenas.

Check deterministic work in CI: bounded queues, invalidation, stale-work rejection, retained memory,
allocations, uploads and unnecessary rebuilds. Unmeasured optimizations are incomplete performance
evidence. Preserve packed terrain storage and shared render resources while measuring implementation
choices.

Windows raw mouse: frame pacing with an 8 kHz mouse and buffered reads are unmeasured on Windows
hardware. In-world screens with a free cursor still receive every raw report, and gameplay reports
are handled one message at a time without the menus' bound.

- [ ] GPU device loss is an app-wide gap: the renderer has no device-loss path or test seam, so no
  subsystem recovers a lost device or the pipelines, bind groups and uploaded textures and
  materials lost with it.

Release qualification starts from a clean install and covers sign-in, a server, a Realm and a
friend's world, survival movement/building/mining/containers/crafting, chat/forms, resource packs,
and an offline local world followed by reload. Required platform, parity and performance evidence
must be complete for the claimed release scope.

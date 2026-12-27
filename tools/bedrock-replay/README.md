# Offline join replay

`bedrock-replay` sends saved server packets through the same private session endpoint used
by the Go core. Run the native client with `--socket-dir` and no `--address`.
The helper has no upstream server option. It rejects captured Transfer packets
before opening the listener. Captures, downloaded packs, traces and reports belong
outside git, preferably in a persistent evidence directory rather than `/tmp`.

## Build and run

Build the Rust workspace binary with the configured build-slot wrapper:

```sh
"$BUILD_SLOT" cargo build -p bedrock-replay
cp target/debug/bedrock-replay "$EVIDENCE/bedrock-replay"
"$EVIDENCE/bedrock-replay" \
  -capture "$FIXTURES/raw.bin" \
  -resource-pack "$FIXTURES/server.mcpack" \
  -socket-dir "$EVIDENCE/bridge" \
  -burst-packets 32 -burst-interval 50ms \
  -timeout 2m -report "$EVIDENCE/replay.json"
```

Repeat `-resource-pack` in stack order. If any pack is encrypted, provide one
`-content-key` entry per pack in the same order, using `-content-key=` for every
plain pack. For a plain pack followed by an encrypted pack, use:

```sh
-resource-pack plain.mcpack -resource-pack encrypted.mcpack \
  -content-key= -content-key "$PACK_KEY"
```

When every pack is plain, omit all `-content-key` flags. Partial key lists are
rejected so a key cannot shift to a different pack.

Wait for `BEDROCK_REPLAY_READY`, then start the native client in another terminal.
On macOS, use an isolated install layout so pack downloads, settings and logs do
not change the owner's install. The executable's location determines that layout, not the
working directory. A copied development binary under
`<isolated-root>/target/debug/cinnabar` uses `<isolated-root>/.local`.
Prepare compatible carrier copies there and record their hashes.
On Windows, retain the repository's firewall-approved executable path and follow
`docs/agents/live-testing.md` before running the client.

```sh
CINNABAR_STAGE_PROFILE=1 \
CINNABAR_STAGE_PROFILE_FRAMES="$EVIDENCE/frames.json" \
"$ISOLATED_CLIENT" --socket-dir "$EVIDENCE/bridge" \
  --assets "$WORLD_CARRIER" --acceptance-seconds 15 \
  --metrics-out "$EVIDENCE/metrics.json"
```

Timed acceptance starts after world readiness. If a diagnostic fixture never
reaches that state, add `-hold 15s` to the helper: it closes the bridge 15 seconds
after the last burst. The native client treats that EOF as a session failure and
exits through AppExit, allowing the frame trace to flush. Record that native
nonzero status as an **expected fixture EOF**, exclude teardown frames, and do not
call it a successful gameplay acceptance run. A timeout or incomplete replay is
an error. A force kill or macOS termination watchdog may lose the native trace.

The client sends Connect and receives a Handoff containing the recorded startup
through StartGame. Pack archives follow as PackData; the remaining recorded
packets arrive as session batches. The first report burst covers startup as one
handoff, independent of the play burst limits. Later bursts use the requested
packet and byte limits. No second Minecraft login runs on the local connection.

## Check client replies

By default the helper drains client frames without inspecting them. Add
`-outgoing-summary` for a packet count and counts by ID under `outgoing` in the
report. Either file flag below also enables the summary.

```sh
-record-outgoing "$EVIDENCE/replies.cnbrcap" \
  -expect-outgoing "$FIXTURES/reference.cnbrcap" -outgoing-id 45
```

`-record-outgoing` writes a new serverbound-only v3 file. `-expect-outgoing` reads
serverbound records from a complete v2/v3 capture, which can be the input capture
or a previous reply recording. Both observe Batch frames after Connect through
client exit or the end of `-hold`. Repeat `-outgoing-id` to select decimal packet
IDs on both sides. Omit it to compare every reply. ID 45 selects Respawn in the
[fog reset fixture](../localserver/fixtures/fog_reset/README.md).

Assertions compare ordered packet IDs and exact body bytes after the header varint.
Timestamps, sequence numbers, subclient bits and batch boundaries are excluded.
A missing, extra, reordered or differing reply fails the run. The report identifies
the first mismatch by zero-based packet index and, for body differences, byte offset.
`BEDROCK_REPLAY_DELIVERED` only confirms server packet delivery. Require a successful
exit and `complete` before using a recording as a reference. Assertions reject gaps,
truncation and empty selections.

## Fidelity and report interpretation

The helper reads legacy raw captures and versioned captures, identified by their magic.

- **v1** (`raw.bin`) repeats little-endian `u32 packet_id`, `u32 body_length`, then
  the body. It has no timestamps, directions or subclient fields.
- **v2/v3** (`.cnbrcap`) is what the client writes with `CINNABAR_PACKET_CAPTURE` (see
  `docs/agents/live-testing.md`). After the magic `CNBRCAP2`, a `u16` format version,
  the `i32` protocol version and the `u64` start time in Unix milliseconds, each record
  is a `u8` kind, `u32` packet ID, `u64` microseconds since the start, `u32` body length
  and the body, all little-endian. Kinds 0 and 1 are clientbound and serverbound
  packets; kind 2 is a gap whose 8-byte body counts packets the client dropped; kind 3
  ends a capture its 512 MiB limit cut short. Markers carry packet ID 0. The client
  records clientbound packets when its session reads their batch from the core, from the
  handed-off startup on, and never records login, handshake or resource-pack offer
  packets. Version 3 prefixes each packet body with its `u64` session packet-tap sequence.
  Its kind 4 records contain the associated packet sequence followed by numeric pick state:
  pick, press and transaction input identities (generation/sequence pairs), target runtime ID,
  last applied target movement packet sequence, applied world-frontier packet sequence,
  remote actor tick, optional render alpha, camera eye/direction, optional inflated pick box,
  previous/current simulation feet, hit point, remaining interpolation steps and presence flags.
  The exact fixed-width layout is owned by `protocol::capture::PickState`. Replay skips picks.
  Zero packet sequences mean unavailable; v2 packets have no sequence. The alpha describes
  rendering and does not translate the recorded simulation box. Assisted points are flagged
  and have no clipped box. Empty mouseover reports use target zero and no box.
  Relay replacements omit pick diagnostics when identical input packet bytes carry different
  frozen states, because the surviving producer cannot be identified.

The delivery schedule skips serverbound records. The report's `capture` section gives the
`format`, `serverbound_records_ignored`, `dropped_packets` from gap records and whether
the capture was `truncated`: stopped by its size limit, or ending inside a record because
the client crashed or was killed while writing. A capture with gaps or truncation replays
the complete records it kept; any other malformed record rejects the file.
The helper reconstructs a header with zero subclient IDs and preserves all selected
bodies and their order. A v2 capture from another protocol version is rejected; for v1,
use a capture from the pinned protocol version, because the report identifies the
protocol supported by the binary, not a version inferred from the capture.

Before the first StartGame, network settings, encryption, login status, pack info
and pack stack are replaced by the session handoff. Supplied local archives
are handed off in command-line order. Their hashes and identities are recorded;
the original offer, experiments, encryption and download timing are not reproduced.
Other pre-StartGame packets and all packets from StartGame onward are retained.
Cache-enabled LevelChunk and SubChunk packets are rejected before the listener opens:
the capture does not include the original client's pre-existing blob store. Terrain
packets whose cache mode cannot be decoded are also rejected. The client turns its chunk
blob cache off for every session it captures, so those captures hold complete chunks.
`CINNABAR_DISABLE_CHUNK_CACHE=1` turns it off without a capture; use it when something else
records the session.

Exactly one StartGame is required. This exercises archive handoff and session
setup, but does not prove fidelity of the original server's login handshake.

Bursts use a fixed schedule starting after Connect. Each play burst is bounded by
both packet count and serialized bytes; packets are never split. When the socket
blocks, later bursts catch up to their original deadlines. The report records
each burst's source record range, scheduled time and actual flush time. Repeat
the same capture, packs, burst settings, client build, carrier hashes, cache state,
presentation settings and focus/occlusion conditions for before/after work.

With a v2/v3 capture, `-original-timing` replaces the fixed schedule with the recorded
times: each play burst is due when its first packet was received, counted from
StartGame's, and packets received within 1 ms of it join the burst within the packet
and byte limits. The report sets `original_timing`. The client records a packet when its
session reads the batch from the core's socket, which it does only when ingress asks for
a packet and has none left; the handed-off startup is recorded at once. While the
original client's ingress was backlogged (a full world-event queue, slow decoding),
those times trail the batch's socket arrival, so `-original-timing` replays the original
client's read pace, slowdowns included, rather than the server's send times. Compare
captures from unloaded sessions when timing matters. v1 captures have no timing and
refuse `-original-timing`.

`complete` means every selected packet was flushed and the ordered byte witness
matched. It does not mean the client consumed every packet or presented the world.
The witness hashes each full packet preceded by its little-endian `u32` length.
The raw capture has its own SHA-256. Reports are created exclusively: an existing
path is an error. `end_reason` distinguishes client exit from planned fixture EOF;
`error` records interrupted runs. Inspect native logs and trace `truncated` too.

The fixture ignores client gameplay requests and corrections. Captures that rely
on missing client-cache blobs or interactive server responses may not produce a
complete world. Synthetic fixtures, instrumented development builds and runs
under build load validate the harness and help attribution; they do not close a
native performance or vanilla parity gate.

## Frame-rate measurements

The client's metrics report includes `frame_sample_seconds`, the sum of recorded
frame durations, and `average_fps`, which divides `frame_count` by that sum.
These use the selected warmup/sample window; dividing by the entire process or
session duration would also include time outside that window.

`one_percent_low_fps` describes the reciprocal mean duration of the slowest one
percent of recorded frames, rounding the number of selected frames up. This is
different from the reciprocal of p99 frame time. Its `lower` and `upper` values
bound the result using the existing histogram; `sample_count` is the number of
slow frames selected. `frame_histogram_resolution_ms` reports the precision.
The exact maximum bounds overflow samples, so long hitches are not silently
clipped at the histogram ceiling. The value is null when no positive duration
has been recorded.

These are client update timings, not a count of frames displayed by the OS.
Retain the present mode, focus/occlusion, world-ready cohort, build profile and
host-load evidence alongside them. Acceptance mode also performs full-world
cohort checks that normal play stops after startup; account for that measurement
cost when attributing a steady-frame bottleneck.

## Tests and a minimal diagnostic fixture

```sh
cargo test -p bedrock-replay
CINNABAR_REPLAY_FIXTURE_OUT="$FIXTURES/repository-startup.bin" \
  cargo test -p bedrock-replay export_replay_fixture -- --nocapture
```

The exported stream uses the committed protocol StartGame, AddActor and Text
fixtures, checked against their manifest hashes. Their bodies are unchanged;
their batch wrappers and test subclient headers are removed. Generated empty
ItemRegistry, chunk radius and spawn-status packets complete the local login.
This is a synthetic sequence with one actor and no chunks, not a captured join.
The committed protocol LevelChunk deliberately has a dummy payload and is omitted.
Use `-hold` for a bounded native probe.
The tests compare packet bytes across the session transport, hand off an
original minimal pack and compare its hash, exercise both shutdown paths, and
reject truncated input, transfers, invalid bounds and reused report paths. v2 tests
rebuild the fixture as a client capture with a serverbound reply, a gap and a size cut,
and check that it replays the v1 witness and that `-original-timing` sends each burst
at its recorded arrival.

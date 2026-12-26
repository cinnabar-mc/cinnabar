# Packet mods

Raw packet access needs the `packets` grant. With it, every session packet passes through the mod in both directions before reaching the server or the client. That trust is the point and the risk: the player allows it deliberately, knowing the mod can see and change everything the session sends. A packet mod does only this; [an ordinary mod can also handle packets](#handling-packets-in-an-ordinary-mod).

One mod relays a session: the first enabled one in the list that handles packets under the `packets` grant. There is no merging of several.

## The contract

A packet mod targets the `packet-mod` world and exports four functions:

| Export | When it runs | Returns |
| --- | --- | --- |
| `start` | Once, when a session begins: the upstream login's display name, XUID and UUID, the login client data as JSON, and the server's startup packets through StartGame as one batch body | The resource packs the mod adds to the session, or an error |
| `on_batch` | For every relayed batch, with its direction (`from-client` or `from-server`) | None forwards the batch unchanged; some body replaces it, and an empty body drops it |
| `tick` | Timed work, about once per client tick (50 ms) | An `outbound` pair of batch bodies to send now, one to the client and one to the server; an empty body sends nothing |
| `stop` | When the session ends | Nothing |

A batch body is the session contract's framing: each packet as a varuint32 byte length followed by the encoded packet, header included, in the session's protocol. The mod works on whole batches under that framing; decoding individual packets is its own business.

Resource packs returned from `start` are zip archives whose manifest identity must not repeat another pack in the stack, and each declares whether it applies above the server's packs or below them.

## Handling packets in an ordinary mod

An ordinary mod can handle packets from the same file, keeping its panel, settings, HUD, drawing and gameplay calls. Export the `packet-handler` world beside `extension` or `player-mod`, and list `packets` among the grants the mod asks for:

```rust
mod_api::bindings::export!(MyMod with_types_in mod_api::bindings);
mod_api::packet_handler::export_packet_handler!(MyMod with_types_in mod_api::packet_handler);
```

The ordinary callbacks always run. The four packet callbacks run only while the player grants `packets`; without it, the mod sees no packets. A file handles packets only if it exports all four with the signatures above.

**The two kinds of callbacks run in separate instances with separate memory.** A `static` set in `frame` is never visible in `on_batch`. They run on different threads under different limits, so a slow frame cannot hold up the session's packets. Share state through `packet_link`:

- `publish` replaces the bytes the other instance reads, up to 64 KiB. It returns false when it did not take them. In `frame`, that means there are too many or another mod is selected to handle packets, so publish again later.
- `read` returns the other instance's bytes if they changed since the last read.

What `frame` publishes appears once its callback succeeds, and stays for the next session, so `start` can already read settings. What the packet callbacks publish ends with the session: `frame` then reads an empty list once. Joining a server starts a fresh ordinary instance, which reads the running session's state again. It must publish its own state again too. If the same file is loaded twice, only the selected copy shares state with the packet callbacks.

For timed work in `tick`, `packet_clock::elapsed_ms` counts milliseconds since the instance started. In an ordinary callback it stays the same until the callback returns, like `screen::elapsed_seconds`. Only `packet_link` and `packet_clock` work in the packet callbacks. Any other ordinary import, such as `hud` or `gameplay`, traps there and ends packet handling for that session, while the ordinary callbacks continue. An ordinary mod cannot import WASI, and keeps the ordinary component size limit.

Granting `packets` or replacing the file during a session takes effect at the next join. After a replacement, the new ordinary callbacks start at once, while the session's packets keep going to the old file's packet callbacks. The two share no state. Withdrawing the grant, disabling or removing the mod stops packet handling at once. Changing any other permission of the mod also stops it, until the next join, because the packet callbacks run only under the exact permissions they started with.

## Building one

Build the guest for `wasm32-unknown-unknown` as in [Getting started](getting-started.md), then pack it for the packet-mod world:

```sh
cargo run -p mod-host --bin mod-host --locked -- pack --world packet-mod \
  target/wasm32-unknown-unknown/debug/my_packet_mod.wasm /tmp/my-packet-mod.wasm
```

The host accepts two binary forms: a `packet-mod` component, or a WASI preview 1 reactor core module exporting the world's canonical ABI. In Rust, build against `mod_api::packet_mod` bindings and export the world.

## Limits

Packet mods run on wall-clock deadlines instead of the per-frame fuel budget other mods use, because a relay cannot pause the session while it thinks.

| Limit | Value | Constant |
| --- | --- | --- |
| Component or module size | 256 MiB | `MAX_PACKET_MOD_BYTES` |
| Each linear memory | 1 GiB | `PACKET_MOD_MEMORY_BYTES` |
| Returned data per call | 256 MiB | `PACKET_MOD_TRANSFER_BYTES` |
| Instantiation deadline | 60 s | `PACKET_MOD_LOAD_DEADLINE` |
| `start` deadline | 5 s | `PACKET_MOD_START_DEADLINE` |
| Ordinary `on_batch`, `tick`, `stop` deadline | 250 ms | `PACKET_MOD_CALL_DEADLINE` |

Each session instantiates the mod afresh under the load deadline. Startup server batches delivered through `on_batch` use the 5-second start deadline too.

WASI is linked only with the `wasi` grant, and only clocks, randomness and captured output: no files, environment, arguments or network. Without the grant, WASI imports are not linked; a component that requires them fails to load.

## Failure means pass-through

Any trap, guest error or missed deadline quarantines the instance. A guest error returned from `start`, `on_batch` or `tick` does the same. From that moment every call passes its batch through unchanged and the mod is not called again for that session — the session survives the mod, not the other way round. The quarantine is logged with the first characters of the guest's error.

Write accordingly. Handle malformed batches by forwarding them, not by returning an error, unless you intend to end your mod's part in the session. Keep per-batch work well inside 250 ms; the deadline is a wall clock, so a slow machine is not an excuse the host accepts. And remember that `start` sees the whole startup sequence at once: the 5-second budget is sized for reading it, not for work you could defer to `tick`.

## Server policy

A server can stop a packet mod by its [stable ID](how-mods-run.md#your-mods-id) like any other mod. The relay is already running when the policy arrives, so the mod sees the traffic before it. From then on every batch passes through unchanged, and its panel, drawing and camera output end. It does not resume in that session, even if the server allows it again: it would have missed packets it needs. The next join starts it normally.

A packet mod can neither hide nor forge the policy. The client keeps the server's policy packets when a mod drops or rewrites a batch, and discards any the mod adds.

See the [packet-mod world](../reference/worlds.md#packet-mod) for the exact export signatures and the linked record fields.

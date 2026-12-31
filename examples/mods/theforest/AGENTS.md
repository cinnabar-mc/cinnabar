# theforest paired mod

A small example of a paired Experience: one server guest and one client part in a
single Cargo project, packaged as `dist/theforest.cmod`. It registers the Forest rock
block and Forest key item, replies to a client ping with a pong, and draws the
`theforest.label` widget when the reply arrives. Follow the root `AGENTS.md` and the
[paired mod guide](../../../docs/modding/src/appendix/paired-mods.md).

## How sessions work here

Every session on this project bases its work on two files: the root `AGENTS.md`
(repo-wide rules: architecture, tests, branches, verification) and this file
(the mod's own workflow). Read both before changing anything. Neither replaces
the other: the root file governs how Cinnabar itself is built and landed, this
file governs how work is organised around the mod — and the mod is the centre
of the work. Tasks usually arrive as "make the client and the server do X with
theforest"; start from the mod (its declarations, messages, assets and local
server run), and only then touch client code when the mod needs client support
(for example the built-in Java-look HUD in `assets/java-hud` and the native
renderers in `crates/ui-screens`), still under the root rules for those crates.

## Layout

| Path | Role |
| --- | --- |
| `Cargo.toml` | Crate `theforest-mod`; `client` and `server` features, exactly one per build |
| `build.rs` | Calls `experience_sdk::project::generate()` |
| `src/lib.rs` | Compiles one half and exposes `shared` through `include_shared!()` |
| `src/shared.rs` | Generator input: project ID, permissions, block/item declarations, messages |
| `src/server.rs` | Server `Experience` impl and message handlers |
| `src/client.rs` | Client `ClientPart` impl, request send and UI update |
| `assets/forest.png` | Original shared art for the block texture and item icon |

`build.rs` generates `mod_shared.rs`, `messages.go` and `registry.json` into Cargo's
`OUT_DIR` from `src/shared.rs` and the `assets/` tree. Do not hand-edit generated
output; change the declarations or assets and rebuild.

## Build, run and verify

Install the tool and wasm target once from the checkout root:

```sh
rustup target add wasm32-unknown-unknown
cargo install --locked --path tools/cxb
```

Then use paired-mod authoring:

```sh
cinnabar-cxb mod build --project examples/mods/theforest
cinnabar-cxb mod run --project examples/mods/theforest
```

`mod build` writes `dist/theforest.cmod` with both halves. `mod run` rebuilds the
package, installs it into `examples/mods/theforest/.local/world`, starts the local
server and joins with client data in `.local/client`. Look for Forest rock and Forest
key in the creative inventory and the `? Forest reply 1` label. Closing the client
stops the server and helpers; restarting the loop is the reload path.

For quick compile checks, check each half separately. Enabling both features at once
is a compile error:

```sh
cargo check --tests -p theforest-mod
cargo check -p theforest-mod --no-default-features --features server
```

Prefer `cinnabar-cxb mod build` when declarations or assets change, since it runs the
full package validation.

## Rules for this mod

- Keep the project ID `theforest` and the declared permissions (`messaging`, `ui`)
  minimal. Shared field, message, direction, revision and ID changes alter the
  registry fingerprint; rebuild and reinstall both halves, and keep existing block
  and item IDs when reusing a saved world.
- The server guest has no world, chat-command or game-mode authority. It only handles
  declared messages and must validate each request against its own state. The local
  server's chat commands, including operator-only `/gamemode` and `/op`, live in
  `tools/localserver`, not in this mod.
- `assets/forest.png` is original sample art covered by this repository's license.
  Put new art in `assets/` (shared, `assets/server/` or `assets/client/`) and register
  new binary artifacts in `tools/architecture/policy.toml` under `owned_artifacts`
  with an ownership record. Never commit game assets, `.local/` worlds, client data
  or `dist/`.
- Keep the crate registered in `tools/architecture/policy.toml` with only
  `experience-sdk` as an allowed dependency; do not add `protocol` or `world` crates
  or new dependencies without updating the policy.

## Branch flow (always the same)

Work is never done directly in the main checkout. For every change:

1. Create one worktree on its own branch from `main`, e.g.
   `git worktree add -b <topic> ../cinnabar-<topic> HEAD`, and move the session
   into it. The main checkout at `cinnabar/` stays untouched except for pulling
   and the final merge; a session that finds work in progress there leaves it
   alone and works on its own branch.
2. Implement in the worktree (mod changes, client changes, or both), run the
   checks the root `AGENTS.md` requires for the touched crates, and commit on
   the branch with a descriptive message.
3. Push the branch to GitHub (`git push -u origin <topic>`).
4. Merge the branch into `main` and push `main`. After integration, remove the
   worktree and delete the local branch; the remote branch may stay.

## Deploy loop (client + mod + local server)

Delivered does not mean compiled: finish by opening the game the way the
sessions here always have — `cinnabar-cxb mod run` (or the `.local` server
script when one is in use) rebuilds the `.cmod`, installs it in
`.local/world`, starts the local server and joins with the client. Verify in
the running client: Forest rock and Forest key in creative inventory, the
`? Forest reply 1` label, any new client behaviour (for example the vertical
HUD columns), and the local chat commands (`/op` before `/gamemode`). Unset
`CARGO_TARGET_DIR`, `CARGO_BUILD_TARGET_DIR` and `CARGO_BUILD_TARGET` before
`mod run`, keep `.local/publisher.seed` private, and never put account details
or server addresses in captures.

## Local environment notes (this machine)

- The MSVC `link.exe` may be missing; build and test with the GNU toolchain
  (`cargo +stable-x86_64-pc-windows-gnu ...`) with `C:\msys64\mingw64\bin`
  first in `PATH` so `dlltool` and gcc resolve.
- A fresh worktree has no `.local/` carriers. Junction it from the main
  checkout for tests and client runs (`mklink /J .local
  C:\Users\matias\code\cinnabar\.local`); it stays gitignored either way.
- A worktree gets its own Cargo build directory via `.cargo/config.toml`;
  dependency builds there can be slow the first time.

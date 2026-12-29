# Local worlds

Single-player worlds run on a local server behind the same core and session endpoint as online play.
The launcher (`crates/launcher-host/src/local_worlds`) owns the world store, the BDS download and the
server processes; the core only routes sessions to the open world. Remaining
work: [the platform ledger](evidence/gates/platform.toml).

## Local server

Choose **Server** under **Create New World → General**. Each new form defaults to **BDS**.
The launcher saves the choice in `world.json` and uses it every time the world opens.
Imported worlds and existing BDS saves use Minecraft's official Bedrock Dedicated Server (BDS).

Creating a BDS world waits for runtime detection and refuses unsupported hosts.
Accepting the Minecraft EULA is required before downloading or opening BDS.

| Runtime | Where |
| --- | --- |
| Native BDS | Windows and Linux x86-64 |
| Container BDS | Desktop hosts with a Docker-compatible runtime |
| Translated BDS | Android ARM64 with the bundled runtime; device acceptance remains incomplete |

The exact server version and container image come from `assets/bedrock-target.json`.
`docker_missing` and `docker_not_running` are reported in world status. Android acquires the
Linux server and pinned guest runtime on first use and does not offer Docker installation.
See [Android](android.md) for the remaining device and lifecycle acceptance work.

### Rust BDS (Experimental)

Choose **Rust BDS (Experimental)** for a Docker-free world. Creating a world saves it and
opens it. Opening either server requires Minecraft EULA consent. Rust BDS downloads run
only on open, never during first-run setup. Cancel from the Worlds progress screen and
reopen the save to retry.

The launcher looks for `CINNABAR_UNASTAR_BIN`, then `unastar` (`unastar.exe` on Windows)
in `<user_data_root>/unastar/`, then beside the core executable. An explicit path must exist.
These local builds skip release checks. Otherwise, the launcher uses its managed release.
The first open downloads the newest Unastar release on GitHub that matches the protocol,
game version and host, or the bundled pin if a three-second check finds none.

A managed release that already reached readiness, and is no older than the bundled pin,
starts without waiting for the network. The launcher then checks for a newer one in the
background, at most every 15 minutes per session, and stages it in
`staged-protocol-<protocol>.json` for the next open, even after a restart. The next open
tries a staged release once. If it fails, later opens use the previous release until
another check stages it again.

For updates and bundled pins, the launcher verifies the archive size and SHA-256, then
checks the executable's protocol, game version, NetherNet, generators and runtime data
support with `--capabilities`. It installs passing builds under
`<user_data_root>/unastar/releases/<tag>-<sha256>/`. Only after the server signals
readiness does the launcher record the newest build in `latest-protocol-<protocol>.json`.
Failed updates leave the previous build available offline. No other backend opens the save.
After a newer build replaces a working one, chat tells the host once, on joining, which version runs.

The launcher checks each binary's capabilities and the JAR's SHA-256 once per session, and
again whenever the file changes. It tries to replace a damaged managed binary.
Local builds reporting `runtime_data: true` require the packs and JAR for every generator.
Other local builds can use cached files offline without downloading either.
The cache lives under `<user_data_root>/unastar/worldgen-data/`.
The launcher verifies SHA-256 before installing each download. It passes these paths to Unastar.

- `UNASTAR_BDS_DIR` and `UNASTAR_DATA_DIR` point to `bds/<version>-<sha256>/`. Only `behavior_packs/`
  and `definitions/` are extracted from the Linux archive pinned in `assets/bedrock-target.json`.
  If either tree is damaged, close the launcher, remove the entire `bds/<version>-<sha256>/`
  directory and reopen the save.
- `UNASTAR_JAVA_SERVER_JAR` points to `java/<version>-<sha256>/server.jar` from
  `assets/java-worldgen-source.json`. The launcher never executes the JAR.
  To replace a damaged JAR, close the launcher, remove that file and reopen the save.
- `UNASTAR_CACHE_DIR` points to `<user_data_root>/unastar/cache/` for the server's startup cache.

Loopback sessions negotiate Snappy framing with compression level and threshold both zero.
Both peers send uncompressed batches. Local builds must accept compression level zero.

To pin a release, copy the official `unastar-release-manifest.json` fields into
`assets/unastar-source.json`, keeping `manifest_url` and `artifact_policy`. Each target
pins its archive URL, size, SHA-256 and executable name. With empty targets, the first
managed install needs a compatible release online.

New and saved Rust BDS worlds offer game rules, cheats, simulation distance and **Generation
threads** (0 lets the server choose). While playing, **Settings → Game** changes cheats and rules
at once. With cheats on, the launcher makes the host an operator by name on each join, because an
offline server trusts no XUID.

Rust BDS stores terrain and player data under `unastar/` in the world's save folder.
Older launchers skip Rust BDS saves. Keep the folder and reopen it with a version that supports Rust BDS.
The old global setting is ignored. Any experimental data in an existing BDS folder stays
there and is not migrated. World packs, multiplayer and `.mcworld` export require a Bedrock level.

New Infinite worlds prefer Java Edition generation (`java`) when `unastar --capabilities`
lists it. Otherwise they use `bedrock`, or `super_flat` on local builds with neither.
Set `CINNABAR_UNASTAR_GENERATOR` before launch to override the Infinite default.
Flat always uses `super_flat`. Unastar keeps each saved dimension's generator and seed.
Reopening a Java world requires a build that supports `java`.

### Saved Dragonfly worlds

Worlds tagged `dragonfly`, including older records with no backend field, remain in the list
with a **Conversion required** label. Opening one reports that BDS cannot open it yet and leaves
its files unchanged. Renaming and deleting remain available. There is no conversion or fallback
server in this version. On desktop, use Settings → Storage to open the local-worlds folder and
copy a backup before using an external conversion tool. Android keeps these saves in the app's
private storage; in-app export and conversion are unavailable. A desktop export copies their
`resources/` packs without activating them. Compatibility of converted chunks,
actors and player data is unverified.
Existing BDS worlds continue to open normally.

## World options

General settings select the name, game mode and difficulty. Advanced, Multiplayer, Cheats and Experiments
use the shared option catalog in `launcher::local_worlds::options`. The catalog owns the labels,
defaults, bounds, cheat gating and BDS destinations. Changing a cheat setting enables cheats;
turning cheats off restores the gated rules' defaults.

World metadata stores individual pending edits and inactive preferences. After a successful open,
the world file supplies the current rules, including changes saved during play. Before BDS starts,
the host updates the owned fields in `level.dat` and preserves other tags. Game rules, starting map,
bonus chest, sleep settings,
respawn radius and daylight settings use level data. Server properties apply cheats, simulation
distance and default player permissions to both native and container servers.
Like a vanilla world owner, the signed-in host is an operator through the install's
`permissions.json`, keyed by XUID; friends and other joiners get the default permission. A start
made while the account's profile loads starts native or translated BDS immediately, then waits
for the host's operator grant before allowing a join. The existing profile-load deadline runs
alongside server startup; container servers still resolve the host before launching.
A signed-out host has no XUID, so it keeps the default too.
Turning multiplayer off limits the server to its host and withdraws friend hosting.
LAN visibility is not offered: both runtimes bind and advertise loopback only, so discovery stays off.
A new world's first start lets BDS create it from server.properties and stops it once ready, so its
own new-world setup (spawn search, world version, flat layers) runs; the host then patches only
owned fields of that level.dat and starts it again. The host never writes level data BDS has not
created.
Reopening waits for the prior server to finish saving before it reloads rules and applies pending edits.
Seed and terrain apply during creation; starting map and bonus chest are also fixed after creation.
The edit screen exposes the remaining options.
Older and imported worlds recover their options from level data. A `level.dat` over 1 MiB is
never parsed or rewritten; that world's options show as unavailable.

While the host plays a BDS world, Settings lists a Game section under World in vanilla's in-game
order and wording. Name, seed, world type, starting map, bonus chest, simulation distance and
hardcore stay locked; cheat rules wait for cheats, and turning cheats off keeps them. Each change
saves at once. Live changes reach the running server through its console (`gamerule`, `difficulty`,
`alwaysday`, `changesetting allow-cheats`); container BDS takes the line through the server's stdin.
Default game mode and default player permission apply on the next start. If a console write fails,
the Game section explains that the saved change applies on the next start. Rules applied live stay
pending until the server exits successfully. A crash or forced shutdown keeps them pending.

For BDS worlds, the Experiments tab in Create World and Edit world offers seven switches for
Upcoming Creator Features, Beta APIs, Experimental Creator Camera Features,
Villager Trade Rebalancing, Experimental Voxel Shape Features, Off-hand Parity and
Nether Spawning Rebalancing.
You can undo a new selection before saving. Once saved, an enabled experiment stays on.
The host preserves unknown switches and prior usage in the `experiments` compound in `level.dat`.
Experiments cannot be changed during play.

The local BDS multiplayer page omits Xbox Live, Realms and friends-broadcast settings.
Hardcore, custom flat presets and Education Edition remain unavailable. Runtime acceptance of
every option across supported BDS platforms remains open.

## World packs

Edit world offers Resource packs and Behaviour packs for BDS worlds. The launcher targets BDS
1.26.70.3 (`server_version` in `assets/bedrock-target.json`). Each world stores packs by id in
its own server folder and lists active packs in priority order, highest first.

| Pack folders | Active list | History |
| --- | --- | --- |
| `resource_packs/` | `world_resource_packs.json` | `world_resource_pack_history.json` |
| `behavior_packs/` | `world_behavior_packs.json` | `world_behavior_pack_history.json` |

- Add accepts a `.mcpack`, `.mcaddon` or `.zip` file. Its packs may sit up to four folders deep or in
  `.mcpack` files of their own. A mixed bundle installs both kinds from either tab, including packs
  with no dependency links. If the archive contains only the other kind, Add names the tab to use.
  Packs on the chosen tab go to the front, replacing copies with the same id. Packs on the other
  tab keep their existing positions and never replace newer copies. Within a list, new packs go
  above their dependencies.
- Installation updates history by pack UUID, recording the version and any declared subpack count.
  Removing a pack leaves its history intact.
  If installation fails, the launcher rolls back the pack folders, active lists and histories together.
- For packs with variants, press Subpack to cycle through the manifest choices and back to Automatic.
  The active list records the chosen folder in `subpack`. Automatic omits that field. Switching
  variants leaves priority and history unchanged. During creation, a bundled
  archive shows the choices for the pack named on its row. Edit the world to change other packs.
- Up, Down and Remove reorder or delete a pack and its copy. Entries a world lists without holding a
  copy, such as packs a server supplies itself, are shown as not stored in the world and can be removed.
- A world exported from the Bedrock game lists its packs without holding them. Find in Minecraft on
  such a row copies the pack from the game's `resource_packs`, `behavior_packs` and
  `development_*_packs` folders (the exact listed version, else the newest) into the world and points
  the entry at that version. It reads those folders only when pressed, never follows links, and
  stays within the archive limits.
- Changes are refused while the world is open or saving. A list file that does not parse is never
  overwritten; extra fields on entries the launcher did not write are kept.
- Worlds imported from `.mcworld` files show the packs they brought.
- Create World offers the same tabs for BDS worlds. Each chosen file is checked when picked and kept
  as a path until Create installs it with the new world; a file that has since gone makes Create fail
  and keeps no world. Android lists no create-time picks because its picked copy is removed first.
- A pack row lists missing dependencies and script requirements. Legacy Dragonfly worlds are not managed.

## World export

On desktop, Edit world saves a closed world to a `.mcworld` file. Unsaved edits are saved first. The
archive takes its name, game mode, difficulty and options from the saved settings, and leaves the
world's own files alone. A `level.dat` larger than 1 MiB is copied unpatched, so it can hold older
settings and only `levelname.txt` carries the current name. A world that is open or saving is
refused, and nothing opens or changes it until the export ends. The file is replaced whole or not at
all; a file that cannot be read fails the export. Importing the result into retail Minecraft is
unverified.

## BDS acquisition

Never bundled or committed. `bds/` beside the worlds dir holds `<version>/` builds with a
`manifest.json` (URL, zip SHA-256, size, platform, time).

- The build is `server_version` in `assets/bedrock-target.json`, fetched from its versioned official URL.
  Without it nothing is downloaded.
- Only https `minecraft.net` / `minecraft-services.net` hosts (including redirects) are accepted; zips are
  size-capped and unpacked with path-escape checks. The runnable install records SHA-256 for provenance.
  Rust BDS checks a separate digest pin for the Linux data archive.
- The EULA gate: opening a BDS world fails with `EulaRequired` until the user accepts the EULA; nothing is
  downloaded before then. Status carries `setup` (state, bytes, runtime, reason, `eula_accepted`).
- Container runtime: the launcher downloads the Linux build on the host (with byte progress) and mounts it as
  `/data`; `bedrock_server-<version>` beside it makes the image skip its own download. The image is
  `bds_container_image` in the manifest (a tag plus sha256 digest); an image without a digest is refused.
- Open stages in `setup.state`: `checking_runtime` (`docker info`), `pulling_image` (`layers_done/total`),
  `downloading` (`bytes_done/total`), `unpacking`; the client shows each on the loading screen.

## Runtime behavior

- **Storage:** `<worlds>/<id>/world.json` plus `db/` (a Bedrock world folder: `level.dat` + LevelDB) and `players/`.
  BDS sees `db/` through a directory link at `worlds/<id>` (junction on Windows) or a bind mount, so one world
  runs at a time. Legacy Dragonfly folders are preserved and never opened by BDS.
- **server.properties / env:** name, gamemode, difficulty, seed, level type, `online-mode=false`,
  the multiplayer player limit, `view-distance` at the client's largest render distance (each
  RequestChunkRadius picks the radius), independent simulation distance (4–12), `transport=nethernet`
  and `enable-lan-visibility=false`. Seed and level type apply at creation only.
- **Downloads** name the agent `Cinnabar-local-worlds`; minecraft.net resets unnamed downloaders.
- **Exposure:** native BDS listens on a random port with offline authentication and the configured player limit.
  The container publishes its transport and enabled discovery ports on `127.0.0.1` only.
- **Lifecycle:** ready on "Server started."; stop is `docker stop` (container) or `stop` on stdin, then kill after 30 s.
  Server processes are tracked children: on exit the client asks the open world's server to stop its
  own way (`stop`, or `docker stop`), cancels a start in progress, and gives the server its 30 s save
  budget before the exit sweep escalates to SIGTERM and kill.
- **World lifetime:** saved worlds start only on an explicit open. Leaving requests a save and
  stop immediately on every runtime, including translated BDS. Reopening waits for the previous
  server's save and backend cleanup before starting another server. Android setup prepares
  reusable startup code in a temporary world; attaching the launcher never starts a saved world.
- **Pause:** BDS worlds keep running while a menu is open or focus is lost;
  status reports `pause_supported: false`.
- **Login:** signed in, the core presents the account's identity. Signed out, it presents a self-signed NetherNet
  identity (BDS refuses anonymous HTTP offers) and an offline login from the client's identity, both admitted
  because `online-mode=false`. The launcher's own loopback BDS retries once with local identity if account
  services fail before the transport opens or the server reports missing account verification keys.
  A server the player adds at `localhost` or a loopback IP shares this retry; there, account authentication
  that outlasts `loopbackAccountWait` in `core/proxy/local_auth.go` also counts as failed.
  A LAN world on the Worlds tab that accepts both online and self-signed login gets the same retry and wait.
  Other server rejections, LAN worlds that accept only online login, servers added at any other address,
  and transfers before login never trigger it.
  The local retry has no account XUID or operator grant; player-data continuity between account-backed
  and local identities still needs acceptance. Player-data persistence needs a stable client identity.
- **Offline:** the client includes loopback ICE candidates for both local HTTP and LAN joins, so
  its transport can use same-device routes with external interfaces down. This does not create a
  missing server route: native BDS gathers ICE candidates only from non-loopback interfaces and has no other
  transport, so on a device with no network its SDP answer carries no candidate. The core fails such
  a join at once with `cinnabar.disconnect.localWorldOffline` rather than waiting for a candidate.
  The Android translator supplies an additional route over the existing loopback interface and
  passes offline transport, signed-out login and spawn in the emulator sandbox. This does not
  change native desktop BDS. Initial Android server/runtime downloads require a connection;
  full-APK and physical-phone offline acceptance remain open.

## Core route

The launcher reports the open world to the core with `local_world.v1`: `state` (`idle`, `starting`,
`running`, `stopping`, `failed`), `world` (`id`, `name`, `game_mode`, `backend`), `target` while running
(`address`, `transport` = `nethernet` | `nethernet-lan`, `lan_address`, `level_name`) and a path-free
`error` while failed. The menu treats a world as ready only once the core has acknowledged the running server's exact route. A session waits while the world starts, fails while it stops or has failed, and falls
through to other routes only when idle. A world that begins opening clears any `connect.v1` selection and
pending transfer. When multiplayer is enabled, the core hosts a running BDS world to Xbox friends
and serves `world_invite.v1` for it.

## Client

`crates/launcher/src/local_worlds` owns the screen model (list, create, templates, edit, delete, open stages,
EULA, Docker modal); `crates/client-shell/src/local_worlds` runs its requests against the launcher's world
manager. Play and the OreUI create/edit screens bind to it.

The Edit world screen saves changes before Play starts the server and when Back or Escape leaves
the screen. Invalid names stay in the form for correction; failed saves keep the edits for retry.
The selected game mode applies to new and returning players. BDS launches use `force-gamemode=true`
(including `FORCE_GAMEMODE` in containers), so existing worlds use the selected mode too.

## v1 limits

Full local-world parity and platform acceptance remain open. Docker-mounted LevelDB on macOS
can be slow. A killed client can leave a container running; the next start of that world removes it
before reserving ports.

## Developer servers

`tools/localserver` and its `cinnabarext` library remain available to server operators and mod
authors. They are never shipped or selected by the launcher. Run `make local-server` in a source
checkout to build the development server and Experience tools. `cinnabar-cxb mod run` builds its
own checkout server under `target/mod-tools`; paired-mod testing does not require a player package.

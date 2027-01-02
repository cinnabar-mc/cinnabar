# Cinnabar

> NOT AN OFFICIAL MINECRAFT PRODUCT. NOT APPROVED BY OR ASSOCIATED WITH MOJANG OR MICROSOFT.
> Cinnabar is an independent client compatible with Minecraft: Bedrock Edition. Minecraft is a
> trademark of Microsoft Corporation; its code and assets belong to Mojang and Microsoft under the
> [Minecraft EULA](https://www.minecraft.net/eula).

> [!WARNING]
> Cinnabar is a non-vanilla client and still in development. Its movement and combat may not yet
> match the official client exactly, so server anticheats may flag you and some servers may ban
> you. Play on servers at your own risk.

A Minecraft: Bedrock Edition client written from scratch in Rust. It plays on real servers, Realms
and friends' worlds with vanilla behaviour, and it's built to run much faster than the official
client.

[![Discord](https://img.shields.io/badge/Discord-Join%20us-5865F2?logo=discord&logoColor=white)](https://discord.gg/MeEz7BEHcM)
[![Website](https://img.shields.io/badge/Website-cinnabar.gg-B22222)](https://cinnabar.gg/)

<img width="1282" height="752" alt="Cinnabar in game" src="https://github.com/user-attachments/assets/ca040799-e00e-4a6e-85f8-a0e28af6ea72" />

| | |
| --- | --- |
| <img alt="Sunset with a shader pack" src="https://github.com/user-attachments/assets/25a2e8fa-23d8-4aeb-8e80-aca9d09dcee3" /> | <img alt="Moonlit river with a shader pack" src="https://github.com/user-attachments/assets/c0a8cdd8-03f2-4188-ae3c-36f516260060" /> |
| <img alt="Light shafts in a cave with a shader pack" src="https://github.com/user-attachments/assets/1622104f-7ea2-4dde-a433-219a5f09103b" /> | <img alt="PvP on iOS" src="https://github.com/user-attachments/assets/b6135da0-ff6a-4b75-ade0-56439be56ca0" /> |

## What you need

**Your own copy of Minecraft.** Cinnabar ships no Minecraft files. After you accept the Minecraft
EULA, setup downloads Mojang's sample resource pack and the Java Edition client for its bitmap
font. It discards the client archive and uses the bundled open font if the download fails.

## Download

- **Stable:** [latest release](https://github.com/cinnabar-mc/cinnabar/releases/latest)
- **Nightly:** daily builds of `main` for macOS, Windows and Linux ([nightly](https://github.com/cinnabar-mc/cinnabar/releases/tag/nightly))

Android is supported today, experimentally: each release has an `arm64-v8a` APK for Android 8 or
newer with Vulkan or OpenGL ES 3.2.

Linux downloads include x86_64 and Raspberry Pi Linux (64-bit ARM). Raspberry Pi Linux targets
64-bit Raspberry Pi OS Bookworm or newer, with Vulkan graphics drivers.

The release notes explain how to open unsigned builds.
No sound? See [docs/audio-troubleshooting.md](docs/audio-troubleshooting.md).

On Windows, choose **Settings → Video → Display → Graphics API → OpenGL** and restart to try
desktop OpenGL 4.3 or newer. Auto keeps the existing platform defaults. If the driver lacks
required features, the saved choice falls back to Auto on startup. Set `WGPU_BACKEND=gl`
to require OpenGL for a launch and report any startup failure instead.

## Build and run

```sh
make play
```

This fetches the vanilla assets, builds the Go core and opens the launcher. Sign in with the
Microsoft device code; the token stays in `.local/auth/`, so never share or commit it. Use
`make play PROFILE=release` for an optimised build, and `make help` for every target.

On Debian/Ubuntu, install `libwayland-dev` and `libudev-dev` first.

### Replays

On desktop, open **Replays** from the main menu and turn on **Background recording**. While you
play, press **F10** or choose **Save last 30 seconds** in the game menu. Saved clips appear in
**Replays**, where **Open** starts the offline editor in its own window. A clip needs the game
assets it was recorded with.

The editor has a timeline, playback speed, a recorded, free or keyframed camera, time of day,
rain, the selected shader pack and video export. Keyboard shortcuts:

| Key | Action |
| --- | --- |
| Space | Play or pause |
| Left / Right, Home / End | Seek one second (stopping at intervening keyframes while paused) or jump to an endpoint |
| [ / ] | Change speed from ¼× to 2× |
| F, P | Switch the free camera or the camera path on or off |
| WASD, Q / E, drag the scene | Move, descend / ascend, look |
| K, Delete | Set or remove a camera keyframe at the playhead |
| T, R, G | Adjust time of day and rain, toggle the shader pack |
| V / Shift+V | Export a landscape / vertical MP4 at the current playback speed and camera mode |
| H | Hide or show the interface, which never appears in exported video |

A clip holds up to 30 seconds of camera movement and a nearby terrain snapshot from the moment
it was saved, with base block artwork. Coordinates are relative, and chat, player names and
other session data are excluded. Camera keyframes last for the current editing session.

Export requires FFmpeg with the `libx264` encoder. Cinnabar looks on `PATH` first, then checks
the standard Homebrew folders on macOS. It saves a silent 30 fps H.264 video in the
`replays` directory at 1280×720 or 720×1280. Export in free camera mode holds the
current shot. `cinnabar --replay <file.cnbrreplay>` opens a clip directly, and
`--replay-export landscape` or `--replay-export portrait` exports its recorded view and exits.
Give a size and rate for more, up to 1080p at 60 fps: `--replay-export 1080x1920@60`.

## What's different

Vanilla behaviour is the default. Everything below is extra:

| Feature | What it does |
| --- | --- |
| **Performance** | Frame pacing, latency and chunk streaming built to beat vanilla. |
| **1.12 PvP feel** | Ships with Bedrock 1.12-style combat visuals: the classic attack swing, hurt flash, enchantment glint and view bob, plus Java-style first-person hand sway and nametags. Java 1.7 and latest Bedrock animations are a Video setting away. |
| **Live resource packs** | Add, remove or reorder packs without leaving the world. |
| **Multi-account manager** | Sign in with several Microsoft accounts and switch between them from the launcher, no signing out. |
| **Server avatars** | Show a logo beside a saved server with one [HTTP response header](docs/server-avatars.md). |
| **Custom skins** | Import custom-geometry (4D/5D) skins and skin packs. See [docs/custom-skins.md](docs/custom-skins.md). |
| **Discord** | Rich presence, plus joining and inviting friends through Discord. See [docs/discord.md](docs/discord.md). |
| **Cinnabar players** | A badge on other Cinnabar players in the tab list, and update notices as soon as a release ships. See [docs/cinnabar-api.md](docs/cinnabar-api.md). |
| **Mods** *(preview)* | Personal WebAssembly mods with reload and explicit grants, plus paired server/client mods with declared blocks, items and typed messages. Start with [the mod guide](docs/modding/src/appendix/paired-mods.md); server client-code execution currently requires the developer switch. |
| **JSON-UI editor** | Preview and edit pack UI exactly as Cinnabar renders it, at [jsonui.cinnabar.gg](https://jsonui.cinnabar.gg/). |
| **Figma to JSON-UI** | A Figma plugin that turns a frame into a JSON-UI screen and resource pack. [Download it](https://jsonui.cinnabar.gg/figma-plugin.zip), or see [tools/figma-plugin](tools/figma-plugin/README.md). |

## How it works

```text
cinnabar (Rust, Bevy/wgpu)  ── local socket ──  bedrock-core (Go)
                                                        └─ NetherNet ─ servers, Realms and friend worlds
```

The Rust client owns everything you see and play. The Go core owns Xbox sign-in, encryption and
the network transports. The target game version is pinned in `assets/bedrock-target.json`.

Built on these libraries:

| Library | Used for |
| --- | --- |
| [protocolgen](https://github.com/cinnabar-mc/protocolgen) | Generates the Bedrock packet codec vendored in `crates/protocol/vendor`. |
| [Axolotl Stack](https://github.com/axolotl-stack/axolotl-stack) | Jolyne (client session library), whose raw packet entries and spawn sequence `crates/protocol` adapts. MIT; see `THIRD_PARTY_NOTICES.md`. |
| [gophertunnel](https://github.com/Sandertv/gophertunnel) | Bedrock login, encryption, resource packs and the packet relay. |
| [go-nethernet](https://github.com/df-mc/go-nethernet) | WebRTC transport for servers, Realms and friend worlds. |
| [go-xsapi](https://github.com/df-mc/go-xsapi) | Xbox Live identity, friends, presence and signaling. |
| [go-playfab](https://github.com/df-mc/go-playfab) | PlayFab sign-in and the menu catalog (featured servers). |
| [dragonfly](https://github.com/df-mc/dragonfly) | Checkout-only server and mod development tools in `tools/localserver`; player worlds use BDS. |

Crate-by-crate layout: [docs/architecture/workspace.md](docs/architecture/workspace.md).
Benchmarks: [docs/benchmarks.md](docs/benchmarks.md).
Roadmap: [docs/roadmap.md](docs/roadmap.md). Change history: [CHANGELOG.md](CHANGELOG.md).

## Contributing

Open pull requests against `main`, the default and release branch. Before pushing, check only what
your change affects:

```sh
cargo run -p devtool --locked -- verify-affected --base origin/main
```

The `Review record` check stays red until a maintainer reviews your latest commit. That is expected,
and you don't need to do anything about it.

Contributor rules are in [AGENTS.md](AGENTS.md) and [docs/agents/](docs/agents/).

## Sponsors

Cinnabar's development is sponsored by:

<table>
  <tbody>
    <tr>
      <td align="center" valign="middle" width="50%">
        <a href="https://clutchd.gg">
          <picture>
            <source media="(prefers-color-scheme: dark)" srcset=".github/sponsors/clutchd-dark.svg">
            <img alt="Clutchd" src=".github/sponsors/clutchd-light.svg" height="32">
          </picture>
        </a>
        <br>
        <sub>Free game clip recorder for Windows</sub>
      </td>
      <td align="center" valign="middle" width="50%">
        <a href="https://warmrack.dev">
          <picture>
            <source media="(prefers-color-scheme: dark)" srcset=".github/sponsors/warmrack-dark.svg">
            <img alt="warmrack" src=".github/sponsors/warmrack-light.svg" height="32">
          </picture>
        </a>
        <br>
        <sub>Hosted compute for developers and their agents</sub>
      </td>
    </tr>
  </tbody>
</table>

## Star history

[![Star history chart](https://api.star-history.com/svg?repos=cinnabar-mc/cinnabar&type=Date)](https://star-history.com/#cinnabar-mc/cinnabar&Date)

## License

[PolyForm Noncommercial 1.0.0](LICENSE). Contact the maintainers for a commercial license.
The mod SDKs, [`crates/mod-api`](crates/mod-api/LICENSE) and
[`crates/experience-sdk`](crates/experience-sdk/LICENSE), are MIT, so mods built on them can use
any license, including commercial ones.
Third-party code and assets keep their own licenses; see
[THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md).

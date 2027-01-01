# Android (experimental)

The Android client is the desktop client built for arm64-v8a Android 8+ devices.
Auto considers Vulkan first and also supports OpenGL ES 3.2. Select **GLES** in
**Settings → Video → Display → Graphics API** and restart to request it explicitly.
If the app crashes natively while it uses Vulkan, during startup or later, the next launch uses GLES
until the app updates or a renderer setting changes, and says so in the menu. This covers Auto and a
saved Vulkan choice. To try Vulkan again, choose Auto, Vulkan or a Vulkan driver and restart.
Detecting a crash after startup needs Android 11; closing the app never counts. GLES requires
`GL_OES_texture_view` or `GL_EXT_texture_view` plus sufficient vertex and fragment storage.
The APK cannot express that choice of drivers as a single install requirement. Startup
checks the available drivers and reports an error if neither can run the renderer.
The APK holds the client library, the Go core, `assetc` and the shader-pack compiler, plus
the prep kit. It ships no game assets: first launch asks you to accept the Minecraft EULA,
then downloads Mojang's sample resource pack and compiles the carriers into the app's private
storage. Consent, progress and any failure appear on the startup screen. Keep the app open
until setup finishes.

## Release APKs

Tagged Beta and nightly releases include `Cinnabar-arm64-v8a.apk` and its checksum in
`SHA256SUMS.txt`. Download the APK from the release and open it on an arm64 Android 8+ device,
allowing installation from that download source when Android asks. Release APKs use a persistent
signing key so later APKs can update the installed app. The desktop updater does not install APKs.
Uninstall an earlier CI test build before installing a release APK; this clears its app data.

On Android 11+, reopening the app after an unexpected exit offers **Copy details** with the
device, a readable exit cause with its numeric reason, and the start and end of long client logs, retaining build and startup context. Consecutive
duplicate log lines appear once with a repeat count. Include those details when reporting a crash.
**Save report** writes a ZIP to Downloads with those details and Android's retained crash trace,
when available. For native crashes on Android 12+, the trace is the original tombstone protobuf;
attach the ZIP to the crash report. Nothing is uploaded automatically.

On Android 15 and newer, a native crash during Vulkan graphics pipeline creation can include
a `vkCreateGraphicsPipelines` entry in the tombstone's `crash_details`. Save the ZIP to keep
this information. Each record gives the Vulkan caller’s thread ID (`tid`), pipeline label,
sample count and shader entry points. Match `tid` to the crashing thread. If the driver
crashes on a separate internal thread, treat the active pipelines as candidates only.
The hex value after an entry point identifies SPIR-V generated for that stage within the
same build. Raw shader modules omit it. The record may be absent if Android cannot supply
a crash-detail handle. A pipeline can include several stages, so the record alone cannot
tell which stage triggered a driver fault.

## Build and install

Install a JDK, Go, CMake, Ninja, a Linux ARM64 GCC/G++ cross-toolchain, librsvg or ImageMagick
for the launcher icon, the Rust toolchain from
`rust-toolchain.toml` with the `aarch64-linux-android` target, the `cargo-ndk` version in
`packaging/android/runtime.json`, and
the Android SDK platform, build-tools and NDK versions pinned there. Then run:

```sh
ANDROID_HOME=/path/to/sdk bash packaging/android/build-apk.sh
adb install target/android/Cinnabar-*-arm64-v8a.apk
```

Without `CINNABAR_ANDROID_KEYSTORE` the script signs with a test key in `target/android`. The
Android CI workflow builds a test APK for pull requests that change `packaging/android/` or the
release workflow, every six hours and on manual runs, and attaches it to the run. Each run uses its own key, so
uninstall an earlier build (which clears its data) before installing a newer one.

## Turnip driver

Adreno devices can run Vulkan on [Turnip](https://docs.mesa3d.org/drivers/freedreno.html), Mesa's
open-source driver, instead of the one the device ships. Select **Turnip** in
**Settings → Video → Display → Vulkan Driver** and restart. The row appears on Adreno devices with
Android 10 or newer. [libadrenotools](https://github.com/bylaws/libadrenotools) loads the driver for
this app only and needs no root. If Turnip cannot start, the launch uses GLES and the menu names the
reason. Device acceptance is still missing.

`packaging/android/runtime.json` pins the driver and loader that every build packages. To try another
arm64 Turnip library or AdrenoTools driver ZIP, name it when building; `none` leaves Turnip out:

```sh
ANDROID_HOME=/path/to/sdk CINNABAR_ANDROID_TURNIP=/path/to/turnip.zip \
  bash packaging/android/build-apk.sh
```

A manual run of the Android workflow takes such a ZIP as `turnip_url` with its `turnip_sha256`.
Drivers run native code inside the app, so package only ones you trust.

## Profile an optimized APK

For native CPU attribution on Android 10+, build an opt-in release APK that permits local
shell profilers and retains Rust line tables and symbol names:

```sh
ANDROID_HOME=/path/to/sdk CINNABAR_ANDROID_PROFILEABLE=true \
  bash packaging/android/build-apk.sh
```

This writes `target/android/Cinnabar-<version>-profileable-arm64-v8a.apk`. It keeps release
optimization settings and does not enable Android's `debuggable` flag. The extra debug sections
make this diagnostic APK larger; normal builds keep their existing symbol settings and disable
shell profiling. Other Cargo profiles are rejected in this mode.

Keep the exact APK with the capture. Its `lib/arm64-v8a/` directory contains the matching
unstripped Rust libraries, including line tables and ELF build IDs; extract them for simpleperf's
binary cache when symbolizing the recording. Record the source commit and APK SHA-256 alongside
the trace. Rebuilding the same source is not a substitute for preserving the sampled binaries.
Go and third-party library symbol settings are unchanged. A test-signed APK cannot update an
installation signed with a different key; use the existing signing identity to preserve app data.

See Android's [profileable manifest documentation](https://developer.android.com/guide/topics/manifest/profileable-element)
and [simpleperf application guide](https://android.googlesource.com/platform/system/extras/+/master/simpleperf/doc/android_application_profiling.md).
This build mode still needs full APK and device capture acceptance.

## Local terrain checks

Run the headless terrain pixel tests on a development machine with a native graphics adapter:

```sh
cargo test --locked -p render --lib terrain_pixels_ -- --nocapture --test-threads=1
```

The tests upload diagnostic chunks through the production renderer and read back completed
frames. They compare terrain coverage across direct and indirect draws and the full and
compact storage layouts, then check occlusion toggles and chunk removal and reupload.
They need no phone, game assets or server. Missing adapters or required capabilities produce
a named missing-fixture message; those cases remain unverified. These checks exercise client
rendering logic on the host's driver and do not establish Android GPU-driver compatibility.

With SPIRV-Tools installed, also validate the translated Vulkan programs:

```sh
cargo test --locked -p render --lib terrain_spirv_validates -- --nocapture
```

Set `SPIRV_VAL` if `spirv-val` is outside `PATH`. The check covers Vulkan 1.0 through 1.3,
shader debug settings, storage layouts and runtime bounds checks. A missing validator produces
a named missing-fixture message; allocation-layout checks still run. Host terrain fixtures also
honor `WGPU_DEBUG=0` to exercise release-style shader debug settings while retaining shader
runtime checks.

Set `MALIOC` to Arm's Mali Offline Compiler to compile the terrain programs for Mali-G57 with
`cargo test --locked -p render --lib terrain_programs_keep_bools -- --nocapture`. Without it
the test reports a named missing fixture and checks only the structural rule.

The same tests can run directly on an arm64 Android device through ADB, without installing
the app, downloading game assets or signing in. Prepare the executable before reserving a
remote phone:

```sh
min_sdk=$(python3 -c 'import json; print(json.load(open("packaging/android/runtime.json"))["min_sdk"])')
cargo ndk -t arm64-v8a --platform "$min_sdk" test --locked -p render --lib \
  --features bevy/android-native-activity,wgpu/gles --no-run
```

Use the test executable printed by Cargo, optionally stripping its debug information with
the NDK's `llvm-strip --strip-debug -o /tmp/terrain-test <test-executable>`. Then run:

```sh
bash packaging/android/test-terrain.sh /tmp/terrain-test <adb-serial> /tmp/terrain-capture
```

Use a fresh directory for each run. Set `WGPU_BACKEND=gl` before the script to require
a GLES capture. The runner defaults to Vulkan, checks the selected GPU,
compares terrain across supported storage layouts and draw paths, and saves completed PNG
frames with adapter metadata. Missing baseline GPU evidence fails the device run; unsupported
optional paths remain named skips. Inspect those frames as well as the test result. The
runner removes its temporary device files, but remote reservations must be released separately.
These diagnostic scenes exercise the production terrain renderer; complete app startup,
server streaming, shader packs and performance still need their own acceptance runs.

## Controls

Under **Settings > Touch**, enable **Tap to toggle sprint** or **Tap to toggle crouch**
to keep that button pressed until you tap it again. Both default to hold. Sprint also ends
when you lift your finger off the stick or open a screen. Crouch stays hold-only in water
and while flying, and tapping it to leave a mount doesn't turn it on. If **Always Sprint**
is on, you can still sprint automatically with the sprint button off.

Enable **Auto-jump** under **Settings > Touch** to jump onto one-block ledges while
walking with the joystick or D-pad. It defaults to off. Crouch to approach a ledge
without jumping.

Tap the eye to the left of the gem at the top of the screen to cycle through first person,
third person from behind and third person from the front.

The stick moves, dragging elsewhere turns, and separate fingers hold jump, sneak, sprint,
attack and use; use also opens a held book. The top-right buttons open pause and the inventory,
and tapping a hotbar slot selects it. Screens without touch handling of their own, such as the
inventory, containers, server forms, the bed, the sign editor and the credits, take one finger
as the pointer; the inventory's close button closes it. Drop items by releasing a held stack
outside the inventory. Swipe Settings content or drag its scrollbar to scroll. Tapping a setting
still activates it; a swipe does not. Settings > Touch adjusts look sensitivity and explains
the on-screen controls. A hardware keyboard and mouse also drive gameplay.

For frame drops during play, tap the gem beside chat and choose **Copy Performance Report**.
Check chat for the result, or look for a notification if chat is hidden. Paste the report into
your bug report.
You can also tap **Copy** beside **Copy performance report** in **Settings > General > Advanced**.

In **Settings > Touch**, choose Survival, PvP or Bridging for the two-, three- or
four-finger starting layouts. **Edit layout** saves your changes to the active slot.
**Share** shows the controls and code together for a device screenshot, and **Copy code**
copies just the code. Enter a friend's code or use **Paste & preview**, check the placement,
then tap **Apply**. **Restore** brings back the preceding setup, even after a restart.

Menus account for display cutouts on Android 9 and newer and rounded corners on Android 12
and newer. The game world still fills the screen.

Import buttons for resource packs, mods, skins and capes open Android's document picker.
For custom geometry, select the skin PNG and its matching JSON together or choose one `.mcpack`.

Launcher text fields, including server addresses and the Social drawer, and the in-game chat
request the on-screen keyboard; tap the chat draft to reopen it after dismissing it. Social
search filters your friends and their worlds; it does not find other Xbox users. The Back gesture or
button closes chat, inventories and other game screens and goes back in menus, like a mouse's
Back button.

## Local worlds

All local worlds use BDS through the bundled translated runtime. Legacy Dragonfly saves
remain in private app storage and cannot open in this version. Export and conversion are
not available in the app yet.

Android APK builds include the Box64 runtime and require
CMake, Ninja and a Linux ARM64 GCC/G++ cross-toolchain. The tested native runtime package
is preserved in a project-owned dependency release, with the same content hash and matching
sources; its URLs are in `packaging/android/runtime.json`. Set `CINNABAR_ANDROID_BDS_CC`
and `CINNABAR_ANDROID_BDS_CXX` if the compilers are not named `aarch64-linux-gnu-gcc` and
`aarch64-linux-gnu-g++`.

The experimental runtime packages an Android-adapted GNU C Library, uses Android-compatible
interface enumeration and name resolution, and requests stronger x86 memory ordering from the
translator. App setup exports Android's default accepted certificate authorities for the server's
own TLS stack and refreshes the export on each launch. An emulator check confirms that the server
reads this bundle; its effect on service authentication and startup time remains unverified.
A target-SDK-35 test app on an Android 15 emulator has started BDS,
created a world, saved a changed spawn position, shut down cleanly and reopened the same world
with SELinux enforcing. Two consecutive runs with every external network interface down also
completed transport negotiation, signed-out login, spawn and clean shutdown using the production
protocol client. The emulator runs needed a longer diagnostic deadline than the standard live
test. This runtime test does not establish acceptance of the complete client APK or physical phones.

Android asset setup acquires the official Linux server and pinned guest runtime after
Minecraft EULA acceptance. It prepares reusable startup code before starting the client, using
an isolated temporary world and the installed server binary. Saved worlds are never opened by
setup. Low available memory defers code generation until a later launch. Worlds can run
uncached in the meantime. A changed server or packaged runtime needs preparation again. Preparation failures
are recorded in the setup log and leave remote play available. BDS world opens
continue without cached code when it is unavailable; they never run another scratch preparation.
No server binaries or game assets ship in the APK. The guest runtime downloads only the required library, checks
its size and SHA-256, and reuses verified cached copies. An older source-archive cache is removed
after the library is verified. Startup code is produced only with twice the cache budget
(`LIMIT_MIB` in `local_worlds/code_cache.rs`) free; cache writes are skipped before creating a
file if they would exceed that budget or leave less free space than it. Physical-phone startup,
shutdown, storage and executable-cache acceptance remain incomplete.
Login, offline play, lifecycle and
performance acceptance remain incomplete across supported Android versions, CPU vendors and
4/16 KB page devices.
The Android runtime supplies a route over the existing loopback interface so an installed world
can be joined without Wi-Fi or mobile data. Initial server and guest-runtime downloads still
require a connection. Earlier startup aborts leave extended reliability testing open.
An available account can join the local server without online verification when account services
are unavailable or the server reports missing verification keys. This local retry lacks the host's
account-based operator grant. Complete APK acceptance and the ten-second startup target remain open.
Saved BDS worlds start only when opened explicitly. Leaving a world requests its save and stop
immediately; reopening waits for the previous server to finish saving and cleaning up. Reusable
startup-code preparation remains separate from saved-world opens; see [local worlds](local-worlds.md).
Physical-phone battery cost and startup timing remain unmeasured.
Local-server startup logs include milestone elapsed times and, when accessible, child-process CPU
time. These entries are available without verbose logging and help distinguish CPU work from waiting.
BDS worlds cannot pause simulation.

With an emulator running, the runtime probe can check the packaged helper under the app's
normal permissions, including IPv4/IPv6 enumeration, offline name resolution, threads, storage and UDP:

```sh
ANDROID_HOME=/path/to/android-sdk CINNABAR_ANDROID_TEST_SERIAL=emulator-5554 \
  CINNABAR_ANDROID_BDS_LIBS=target/android/stage/lib/arm64-v8a \
  python3 -m unittest discover -s packaging/tests -p test_android_box64.py
```

Put the SDK platform-tools and JDK on `PATH`. The probe uses an original Linux test program
and does not require Minecraft assets or a server download.

## Not supported yet

Typing sign or book text still needs a hardware keyboard. Featured servers need only
sign-in, whose code you enter on another device.
The perspective button and the utility menu's emote wheel and player list are untested on a device.
Dropping the held item from the hotbar, pick block and mod or server Experience key bindings
still require a keyboard, mouse or controller. Also missing are Back during
gameplay, clipboard access in text fields, opening links, Microsoft sign-in while the app is in the background,
touch scrolling in forms and menus outside Settings,
and the native touch layouts, remapping and control customization. Device performance, audio
and suspend/resume are untested. See
the [platform](evidence/gates/platform.toml) and [rendering](evidence/gates/rendering.toml) ledgers.

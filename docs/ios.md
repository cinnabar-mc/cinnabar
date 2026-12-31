# iOS (experimental)

The iOS client is the desktop client built for arm64 iPhones and iPads on iOS 17+, rendering
with Metal. iOS lets an app neither start other programs nor compile code at run time, so the Go
core and the asset compiler link into the app itself. You sideload it yourself; it is not on the
App Store. It has run on an iPhone 18 Pro Max: menus, sign-in, joining servers and shader packs
work; touch input is lightly tested. First-launch setup has not run on a device yet.

On iPhone Duo, the game uses the available display area when folded or unfolded.

## Install

1. Download `Cinnabar-arm64-unsigned.ipa` from a nightly or Beta release.
2. Sideload it. Each tool signs the IPA with your Apple ID; a free one signs it for 7 days, so
   sideload it again to renew.
   - [iloader](https://iloader.app/) on a computer: connect the device by USB, trust the computer,
     sign in, and choose **Import IPA**. On Windows it works with iTunes from the Microsoft Store.
   - [Sideloadly](https://sideloadly.io/) on a computer. On Windows it needs iTunes and iCloud from
     Apple's website instead of their Microsoft Store versions.
   - [AltStore](https://altstore.io/) or [SideStore](https://sidestore.io/) on the device.
3. After the first install, enable **Settings > Privacy & Security > Developer Mode**, restart when
   asked, and if iOS says the developer is untrusted, trust it in
   **Settings > General > VPN & Device Management**.
4. Open Cinnabar and accept the Minecraft EULA. Setup downloads Mojang's sample resource pack
   (about 160 MB), prepares the assets on the device, then starts the game.

Setup needs about 1 GB of free space. Keep Cinnabar open while it runs: iOS pauses apps in the
background. If the download fails, **Retry** continues where it stopped, and closing the app loses
only the assets being prepared. Later launches skip setup until an update changes the assets, which
usually rebuilds them from the pack already on the device. Setup logs to `data/logs/first-run.log`.

iOS stops an app that passes its memory limit, about 3.3 GB on a 12 GB iPhone, and servers that
send large resource packs can pass it while the world loads. The App ID's **Increased Memory
Limit** capability raises the limit. iloader's Import IPA leaves it off, but once it is on for
the App ID, later installs keep it; `isideload`'s `install_app` turns it on when its
`increased_memory_limit` argument is true.

## Build your own IPA

The iOS workflow builds `Cinnabar-<version>-unsigned.ipa` for a branch and attaches it to the run as
`cinnabar-ios-unsigned`. Push a branch named `ios/<anything>` to your fork of the repository (enable
Actions on the fork first) or run the iOS workflow by hand, then download it with
`gh run download <run id> -R <you>/cinnabar -n cinnabar-ios-unsigned`.

To build locally, install Xcode 27.2, the iOS Rust target (`rustup target add aarch64-apple-ios`),
Go and librsvg or ImageMagick, then run

```sh
bash packaging/ios/build-ipa.sh
```

If you have multiple Xcode installations, set `DEVELOPER_DIR` to the desired Xcode's
`Contents/Developer` directory. The IPA lands in `target/ios/`.
Pinned values (bundle id, deployment target, Xcode version) live in
`packaging/ios/runtime.json`.

### Offline or pre-bundled assets

To skip setup on the device, compile the assets on your own computer and copy them into the IPA,
both from a checkout of the IPA's own commit, which starts the app's `client.log`:

```sh
make assets
python packaging/ios/add-assets.py path/to/Cinnabar-<version>-unsigned.ipa
```

This writes `Cinnabar-<version>-assets.ipa` beside the input (`--out` picks another path,
`--local` another `.local` directory). The assets stay on your machine and device. The app ignores
assets that another commit's compiler made and runs setup instead.

## Logs and configuration

For frame drops during play, tap the gem beside chat and choose **Copy Performance Report**.
Check chat for the result, or look for a notification if chat is hidden. Paste the report into
your bug report.
You can also tap **Copy** beside **Copy performance report** in **Settings > General > Advanced**.

The app's `Documents` folder appears in the Files app under **On My iPhone > Cinnabar**. Logs are
in `data/logs`, settings and `servers.json` in `config`. Include the newest log when reporting a
problem.

Import buttons for skins, capes, resource packs and shaders open the Files picker. It shows every
file, because iOS doesn't know most of these formats, and Cinnabar refuses the wrong kind. Importing
a world ends in an error for now, because iOS has no local worlds.

The experimental Java shader-pack renderer takes a pack's zip through **Settings > Shaders**. Packs
render at the screen's native 3× resolution, so a heavy pack is GPU-bound on a phone. Its lower
quality profiles cost less.

## Controls

Under **Settings > Touch**, enable **Tap to toggle sprint** or **Tap to toggle crouch**
to keep that button pressed until you tap it again. Both default to hold. Sprint also ends
when you lift your finger off the stick or open a screen. Crouch stays hold-only in water
and while flying, and tapping it to leave a mount doesn't turn it on. If **Always Sprint**
is on, you can still sprint automatically with the sprint button off.

Enable **Auto-jump** under **Settings > Touch** to jump onto one-block ledges while
walking with the joystick or D-pad. It defaults to off. Crouch to approach a ledge
without jumping.

The same on-screen touch controls as on Android: the stick moves, dragging elsewhere turns,
and the buttons jump, sneak, sprint, attack, use, pause and open the inventory. Menu controls
stay inside the screen's safe area, clear of rounded corners and display cutouts. Menu fields
and chat use the space above the docked keyboard. Tap outside a field to dismiss the keyboard. In chat,
Return sends the message and closes chat. Tap the background or a plain message to
return to gameplay and keep the draft for the next time you open chat. The command shortcut
resumes a command draft or starts a new command with `/`. A Bluetooth keyboard and mouse work
only as far as winit's UIKit backend delivers their input.

**Settings > Touch** has the same layout slots, editor and Restore action.
Take a device screenshot from **Share** to include the code. Enter a friend's
code with the keyboard, then tap **Preview** and **Apply**.

## Not supported

- Local worlds, mods and anything that needs JIT or a second process.
- Saving files through the picker, such as exports.
- The crash monitor and native crash dumps; Rust panics still write crash folders.
- Clipboard access in text fields.

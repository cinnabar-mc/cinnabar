# iOS (experimental)

The iOS client is the desktop client built for arm64 iPhones and iPads on iOS 17+, rendering
with Metal. iOS lets an app neither start other programs nor compile code at run time, so the Go
core links into the app itself, and there is no prep kit: the IPA cannot prepare game assets on
the device. You sideload it yourself; it is not on the App Store. It has run on an iPhone 18 Pro
Max: menus, sign-in, joining servers and shader packs work; touch input is lightly tested.

On iPhone Duo, the game uses the available display area when folded or unfolded.

## Get the IPA

Every nightly and Beta release attaches `Cinnabar-arm64-unsigned.ipa` beside the desktop
downloads. For a build of your own branch, the iOS workflow builds
`Cinnabar-<version>-unsigned.ipa` and attaches it to the run as `cinnabar-ios-unsigned`. Push a
branch named `ios/<anything>` to your fork of the repository (enable Actions on the fork first)
or run the iOS workflow by hand, then download it with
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

## Add your assets

The IPA carries no game art, audio or pack files. Compile the carriers on your own computer,
then copy them and the vanilla resource pack into the IPA.

```sh
make assets
python packaging/ios/add-assets.py path/to/Cinnabar-<version>-unsigned.ipa
```

This writes `Cinnabar-<version>-assets.ipa` beside the input (`--out` picks another path,
`--local` another `.local` directory). The assets stay on your machine and device.

Run both from the IPA's own commit, listed at the start of `client.log`. If world data fails to
load after the menu opens, the menu stays available but joins are blocked. Check the
`World startup failed` line, rebuild the assets and sideload the corrected IPA.

### Recover a missing carrier

If `client.log` reports a missing atmosphere carrier, install the `-assets.ipa` made above.
The unsigned download alone has no game assets and iOS cannot build them on first launch.

To keep an existing installation, extract your `-assets.ipa` as a zip and copy
`Payload/Cinnabar.app/local/assets` into the app's `Documents/data` folder. In LiveContainer,
open the **data folder** of the selected Cinnabar container. Check that
`Documents/data/assets/compiled` contains the carriers, then relaunch. A complete bundle
takes priority. The app reads the carriers and vanilla pack from one location.

## Sideload from Windows

Either tool signs the IPA with your Apple ID. A free Apple ID signs it for 7 days; sideload it
again to renew. Either way, after the first install enable **Settings > Privacy & Security >
Developer Mode**, restart when asked, and if iOS says the developer is untrusted, trust it in
**Settings > General > VPN & Device Management**.

- [iloader](https://iloader.app/) works with iTunes from the Microsoft Store: connect the device
  by USB, trust the computer, sign in, and choose **Import IPA** with the `-assets` IPA.
- [Sideloadly](https://sideloadly.io/) needs iTunes and iCloud from Apple's website instead of
  their Microsoft Store versions; open the `-assets` IPA in it and sign in.

iOS stops an app that passes its memory limit, about 3.3 GB on a 12 GB iPhone, and servers that
send large resource packs can pass it while the world loads. The App ID's **Increased Memory
Limit** capability raises the limit. iloader's Import IPA leaves it off, but once it is on for
the App ID, later installs keep it; `isideload`'s `install_app` turns it on when its
`increased_memory_limit` argument is true.

## Logs and configuration

For frame drops, open **Settings > General** and scroll to **Advanced**. Tap **Copy** beside
**Copy performance report**, then paste the result into your bug report.

The app's `Documents` folder appears in the Files app under **On My iPhone > Cinnabar**. Logs are
in `data/logs`, settings and `servers.json` in `config`. Include the newest log when reporting a
problem. The build includes the experimental Java shader-pack renderer: drop a pack's zip into
`data/shaderpacks` and pick it in the Shaders tab. Packs render at the screen's native 3×
resolution, so a heavy pack is GPU-bound on a phone; its lower quality profiles cost less.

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

## Returning to a server

Cinnabar asks iOS for extra time to keep a server connection alive when you
switch apps. When you return, **Checking connection…** covers the world until
the server responds. If the connection expired, Cinnabar tries to reconnect
once using the same account and server. Choose **Cancel** to leave instead.

## Not supported

- Local worlds, mods and anything that needs JIT or a second process.
- Compiling assets on the device. [Add your assets](#add-your-assets) from a computer.
- The crash monitor and native crash dumps; Rust panics still write crash folders.
- Clipboard access in text fields.

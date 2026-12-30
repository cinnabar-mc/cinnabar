# OreUI screens

Vanilla draws some screens with OreUI (a web UI bundle, `data/gui/dist/hbui`) instead of JSON-UI.
Cinnabar organizes Settings into sidebar groups. Video opens on Overview, with tabs for
Display, Performance, Graphics, Camera and HUD. Appearance groups menu and cosmetic settings.
VSync is Off or On. iOS hides it and Variable Refresh Rate, because its surfaces are always
synchronized.
Press Ctrl+F to search. Select a result’s path to jump to its category, or adjust it in place.
Hover over a setting or focus it to reveal its star. On touchscreens the star is always visible.
Select the star to add the setting to Favorites. Saved stars stay gold until you select them again.
Modified (N) counts the changed settings and bindings and lists them with arrows that restore
their defaults. A macro with a command but no key has no arrow; clear its command instead.
Each page of settings has its own reset, except Updates; Language and Account have none either.
Video’s Overview resets every Video tab, and each other tab resets only itself. Only Privacy
resets its own choices where another page shows them too. General and the Modified list can also
reset everything except Privacy, Discord and update choices, your language, favorites, macro
commands and touch layouts. After a page, mapping or full reset that changed something, a bar
offers to undo it until you dismiss it or leave Settings. A single row’s arrow makes no such offer.
Press the value beside a slider, or type digits while the slider has focus, to enter an exact
number. Enter or leaving the box applies it, and Escape cancels.
Favorites live in the `.cinnabar-favorites` directory
beside `settings.json` so that saving preferences with an older release keeps your favorites.
Back up the file and both Favorites directories when moving profiles. If
`.cinnabar-favorites-recovery` contains a list for the profile, the client uses
that list. It preserves pin changes when the primary list cannot be replaced.

Settings → General exports settings and key bindings to a JSON file under `settings-exports`.
Imports require confirmation. Favorites, server pins, command macros and their bindings,
privacy, recording, logging and update preferences stay on this device.

The other routes below retain their documented selection policy. OreUI is drawn in our
own code with vanilla component geometry, states, spacing and type metrics, using shipped original
artwork. Text uses shipped Cinnangles faces; Minecraft content is never
bundled or committed.

OreUI body text uses Cinnangles Seven and headings use Cinnangles Ten, both derived from the
shipped Cinnangles Sans. `make font-seven-assets` and `make font-ten-assets` build optional,
hash-checked carriers ahead of startup. Missing or invalid carriers use the default font.
Each face maps its Latin, Greek, Cyrillic and symbol ranges; the shipped Sans carrier draws the remaining
supported characters in the Basic Multilingual Plane. Missing regular, bold, italic and monospace mathematical Latin
letters and digits are derived from the source Latin glyphs when building shipped carriers.
Bold adds one source texel and italic uses a stepped lean. These original fallback glyphs
make styled server MOTDs readable; they do not establish native fallback-font parity.
Sans rasterizes at 18 px/em. Ten, Seven, Five and Five Bold ship as face bundles of unhinted
FreeType rasters: a filtered 52 px distance field, plus exact coverage for physical sizes 1-9 px.
Their outlines use a 1000-unit em; the runtime loader applies generated pair spacing at each
raster em. The carrier table owns line metrics; source glyphs supply word
spacing and bearings. Sans pixel-grid text snaps its final unrotated
glyph edges to device pixels; face rasters draw filtered at their semantic size.
With consent, preparation overlays the [pinned Java bitmap font](../assets/java-font-source.json)
on Sans only. Unmapped characters keep their outlines. A failed download leaves a complete
open-font carrier, and a later preparation can upgrade it. Direct `font-assets --font`
exports for the JSON-UI editor and Figma plugin always use the open font.

Five and Five Bold are registered as optional OreUI roles for future screens. Build them with
`make font-five-assets` and `make font-five-bold-assets`. JSON-UI `font_type: "smooth"` labels
use the optional Noto Sans face (`make font-smooth-assets`), then pack sheet glyphs and Sans; without it
they keep the default font. See the [font build instructions](../tools/fonts/README.md)
and [license notices](../THIRD_PARTY_NOTICES.md#cinnangles-fonts).
Source coverage is complete, but characters absent from the source, script shaping, owner visual acceptance, and live per-scale text parity remain open gates.

## Screen routes

The client picks a tech stack per screen: a non-zero dev override wins (1 OreUI, 2 JSON-UI),
then a preference option, then OreUI only when the screen's OreUI version is both selected
and supported. Treatment toggles are true only when the service's treatment list names them, so they default off. The local install's `routes.json` lists screen routes.

| Screen | Route | Default | Cinnabar |
| --- | --- | --- | --- |
| Main menu | `/main-menu` | Vanilla: JSON-UI; owner-requested design extension | Shared title above OreUI action and character panels; compact utility buttons |
| Play | `/play/:tab` | **OreUI** (selected and supported) | OreUI, drawn natively |
| Add / edit server | server draft | Owner-requested design extension | OreUI modal, scrollable fields and fixed Save / Join actions |
| Pause | game menu | Owner-requested design extension | Uniform world overlay, OreUI action panel and interactive character card with Dressing Room access |
| Connecting / loading | world-entry progress | Owner-requested design extension | OreUI progress card; existing stage, cancellation and download fraction semantics |
| Create / edit world, templates | `/create-new-world`, `/edit-world`, `/start-from-template` | **OreUI** (1.26.50: Create has no JSON-UI path) | OreUI; General and Advanced tabs only |
| Death | `/gameplay/death` | JSON-UI through the OreUI entry point | Carrier `death.death_screen` |
| Bed | `/gameplay/bedtime` | **OreUI** | OreUI |
| Settings | `/oreui-settings` | OreUI in the supplied vanilla witness | Native OreUI; shared persisted values, input bindings and OreUI pack variants |
| Dressing Room | classic skin selector | Owner-approved custom layout | OreUI character preview and skin cards; installed starter skins and imported PNGs |
| Disconnected | `/disconnected` | JSON-UI unless treatment toggle 0x42 (default off) | `disconnect_screen.json` |
| Send invites | invite screen | JSON-UI (dev override only) | not built |
| Inventory, trade, containers | `/gameplay/inventory` ... | JSON-UI (dev option only) | JSON-UI container screens |
| Profile, inbox, message, friends drawer, add friend, screenshots, storage, report | various | **OreUI-only** (no JSON-UI switch) | OreUI for profile, inbox, friends drawer |
| Achievements | `/achievements` | OreUI, needs Xbox Live | not built |

The route policy for other screens was established against 26.30. Settings follows the
current target's registered controls and the supplied vanilla witness. Its local component
witness is 1.26.51.01; a version-matched native capture at the same resolution and scale
remains necessary to close the parity gate.

Global Resources is an owner-requested design exception: expandable OreUI pack cards,
an immutable Vanilla Textures base card, staged priority controls, and a variant picker.
Apply compares the staged stack with the last runtime acknowledgement. Imported artwork
uses the existing bounded artwork loader.
Expanded card details share equal interior gutters. Settings opened from a game keeps the
world beneath its dimming overlay; launcher Settings keeps the title background.

Dressing Room uses a custom OreUI wardrobe with Steve, Alex and imported skins. Skin and cape
selection are independent and persist across launches; both reach the local character and network
skin. Official Java cape textures download into the private runtime cache. Custom PNG skins and
capes support rename and removal. The fitted preview has idle arm motion, drag rotation and mouse
head tracking.

The Cosmetics section groups items by collection, the first catalog tag, and lists each slot's worn
item under the character with its own remove button. Slot tabs only filter; they never unequip.
"Owned only" hides locked items. A bar that stays in view at every window size names the chosen
item and equips it.
An item tagged `exclusive` is listed only for accounts that own it, and `free` is never a
collection name.

Home and Pause fit the interactive character inside their own cards. Profile remains
a separate screen.

Pause, server drafts and loading use an owner-requested OreUI design rather than vanilla's legacy
dialogs. Server drafts close from the corner X; shared fields center visible glyphs inside an even
inset border. Pause uses the current account name and server-pack title. Its caption and actions
form a bottom-aligned group, with extra breathing room above the logo. Loading keeps
the installed dimension backdrop beneath a dark tint and groups server branding with a compact
status card. Terrain keeps its grey tint; dimension travel names the destination over its own
full-resolution scenery, center-cropped to fill the viewport beneath a dark tint. The installed
grass block and existing netherrack/End-stone item icons identify each destination. Optional scenery
loads once from the user-data `assets/dimension-loading/{overworld,nether,end}.png` files. Missing
scenery keeps the charcoal backdrop; missing icon art leaves the destination text. Unknown dimensions
use a generic label. Terrain and dimension cards use a neutral edge and shadow. Connecting keeps its panorama
treatment. Unknown progress uses the OreUI
cube loader; pack downloads show their actual completion fraction. Pause has no decorative green
stripe above its logo.
OreUI buttons, toggles, links and dropdowns play vanilla's `random.click` at volume and pitch 1;
sliders and text fields stay silent. The sound follows the theme's timing: a primary mouse button
going down, a keyboard or gamepad selection, a finger resting 150 ms or a tap completing sooner.
Disabled controls have no target and stay silent. JSON-UI and container screens play the sounds
their controls declare. Other authored interface feedback and gameplay sounds keep their existing
playback path.

The owner-requested home layout places the shipped logo above the Play and interactive character
panels. Servers and Settings are secondary; Realms remains a quiet text action. Compact utility buttons group account, friends, inbox and quit below the panels.
The footer names the app version, Minecraft version and protocol number from their shared sources.
Compact screens retain Dressing Room access. Home scales its logo, panels, text and footer together
when its actions would overflow, down to the client window minimum, without scrolling. Pause scales
its actions and text together when needed. Layouts that already fit keep their existing geometry.

The owner-requested motion extension uses finite cubic easing: 85 ms for highlights,
45 ms for depression, 80 ms for release/dialog exits and 120 ms for entrances. Segmented
choices retain independent selection state and stay lowered while selected. Switch travel takes
100 ms, radio diamonds ease their selection and settings/Play/Inbox icon glimmers complete in 200 ms.
Text fields use the shared caret blink. Newly inserted characters reveal in 75 ms with a small
rise, sharing the final line layout; edit caret travel uses the same duration. Pointer and keyboard
caret placement stays immediate. Play tabs load their native border images and category icons.
Inbox uses native category faces, independent sidebar/message scrolling and illustrated,
category-specific empty cards. Its category changes animate only the message pane; message views,
maintenance pages and deletion dialogs use the same finite transitions. Background dimming eases in 100 ms and out in 80 ms. World tabs animate their content;
joining stages animate on semantic changes without replaying for download progress updates.
Click targets stay fixed and input remains immediate. Settings → Appearance → Screen animations
disables these transitions; toggling it settles active motion immediately. Settled controls keep
their native artwork. Live animation review remains open.

## Runtime artwork

- Cinnabar ships original artwork for OreUI icons, control faces, animations and illustrations.
  Artwork keys use stable names under `assets/`. Sleep animations and stills share the `sleep_` prefix.
  `tools/oreui_icons` generates the PNG sources and `assets/oreui-icons-source.json`.
  `make oreui-icons-assets` compiles the hash-checked carrier.
  Button faces keep the native state-specific nine-slice insets. Switches, sliders, segmented
  controls and radio diamonds use their native role fills and bevel geometry.
- Nothing is read from an installed game. The profile banner and Create New World preview show
  plain panels until they draw from the fetched resource pack's panorama.
- Cinnangles Seven supplies body text and Cinnangles Ten supplies headings. The compiled
  carriers retain each face's em and vertical metrics for semantic sizes, line heights and
  letter spacing. The default HUD and JSON-UI font remains independently selectable.
- Without the carrier, drawn artwork remains a diagnostic fallback. Neither look satisfies the
  native artwork parity gate. One rem is five GUI pixels; one texel is 0.2rem.

Code: the `oreui` crate, `crates/oreui/src/` (paint, grid, icons, widgets, one file per screen,
`images.rs` for the runtime artwork loader and `fonts.rs` for the shipped faces). Its adapters in
`crates/client-ui/src/ui_runtime/presentation/forms/oreui_runtime.rs` project runtime state into
its typed inputs. The saved-accounts picker, which vanilla lacks, is an OreUI modal menu. Profile models, feed projections, and value formatting live in
`crates/launcher/src/menu/`; app owns service polling and command dispatch.

## Screenshot checks still needed

- Settings: full native option coverage, controller binding glyphs, account management,
  Touch/Party services, and storage subroutes remain incomplete. Runtime
  artwork and shipped Cinnangles font carriers are integrated; locale shaping, hidden-tab
  animation resumption and matched captures remain open; see [the UI ledger](evidence/gates/ui.toml).
- Bed: text colour and secondary-button theme colours (unrecovered).
- Death: the carrier owns its gradient, title, reason and button layout. Controller
  timing, death camera, respawn transitions and hardcore variants still need matched
  native captures.
- Profile: the vanilla card, Overview and Stats layout is implemented. Matched vanilla
  captures, full navigation, screenshot persistence, privacy/offline distinctions and achievement
  reward/progress metadata remain incomplete; see `profile-parity.md` and [the UI ledger](evidence/gates/ui.toml).
- Inbox: matched captures, preference toggles, subscriber variants and rich message templates.
- Friends drawer: search field (not interactive), tab icons, the People list (only friends
  currently in worlds are known).
- Create / edit world and templates: matched captures, compact choice dropdowns, functional
  Multiplayer, Cheats, pack and experiment tabs, Hardcore, Realm creation, and the
  "Leave Create New World?" prompt.
- Play: tab bar bevels, world rows (thumbnails are placeholders; no pager or grid mode), the
  Servers tab's classic layout (the `servers_tab_v2` flag's default is unknown), the Realms tab
  details (shows the first Realm; no selection).
- Add server, Pause and loading: owner live review of the custom layouts, focus and scaling.
- Every screen: native text metrics and runtime artwork at matched resolution and scale.

## Reference screenshots

The PlayCover install can be launched normally from PlayCover to capture reference screenshots
by hand; do not automate its UI, and keep captures out of git (see `AGENTS.md`).

Create New World uses the installed preview and category art, solid form rows and the same native
choice faces as Settings. Sidebar/form tabs scroll independently and retain their surrounding
screen during quick category changes. The world backend's unsupported categories, Hardcore and
Realm creation remain disabled; the Realms action keeps the owner's quieter commerce treatment.
Advanced separates Backend (Dragonfly/BDS) from World generator (Normal/Flat). BDS is the
default; selecting unavailable BDS shows its detected Docker warning without changing the generator.
Dragonfly supports only Flat; creating a Normal world with it shows a validation message.

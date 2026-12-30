# Settings and storage

A personal mod with the `settings` grant can save JSON preferences through `settings` and named byte documents through [`storage`](../reference/storage.md). For files meant for the player, such as exports and recordings, it can also write to an [output folder](#output-folders). There is no other filesystem access.

```rust
use mod_api::bindings::cinnabar::extension::settings;

let stored = settings::load(); // Result<String, String>
let saved = settings::save(r#"{"version":1}"#); // Result<(), String>
```

Both functions need the `settings` grant; without it they return an error. See [Grants](grants.md).

## The companion file

The companion is a fixed file beside the selected component — `settings_companion` resolves it as the component path with its extension replaced by `settings.json`. For a directory package, it is `<directory name>.settings.json` beside that directory. You never name or open it; the host reads it before your mod starts and hands its contents to `settings::load`, and writes what you save. Moving or renaming a component changes that path; move the companion separately if you want to keep its settings. The registration list rejects duplicate component paths and active mods sharing a settings companion.

Rules the host enforces on `save`:

- The payload must be a JSON object — not an array, not a bare value.
- It is at most `MAX_SETTINGS_BYTES` (16 KiB).
- The write is staged during the callback and queued only after the callback succeeds: a callback that traps saves nothing from that callback. The background writer replaces the companion atomically; a successful `save` does not mean the disk write has finished.

`load` returns the stored string as-is, or an empty string when nothing has been saved. Parsing and migrating it is your job.

## Private documents

Use `storage::write("notes", bytes)` to save opaque bytes. Each accepted request returns a unique ID for this guest and stays pending until the callback succeeds and the background worker finishes. Call `storage::poll(id)` once per later frame while waiting. Handle an error from either call. A failed callback discards its request and leaves any completion it polled available again.

| Request | Completion |
| --- | --- |
| `list()` | `Names` in lowercase, sorted by name |
| `read(name)` | `Data` with the exact bytes, including an empty value, or `Missing` |
| `write(name, data)` | `Done` after atomic replacement |
| `remove(name)` | `Done` or `Missing` |

The worker runs requests in submission order. You can submit a write and a read together, then poll the read first. The worker decodes the file once per batch and atomically saves all its changes together. It saves first when a request would change a document that the batch already changed, so every result describes bytes that reached disk. An identical write succeeds without a replacement. If a save fails, its first change and all subsequent requests in that batch report errors.

Up to eight requests may be outstanding, including unconsumed results. Another request returns an error. Polling an unknown or consumed ID also returns an error. More than 32 calls per callback, including polls and refusals, trap the guest. World changes preserve pending requests and results while the guest survives. A guest restart discards the IDs. A later callback trap does not cancel committed requests. Shutdown gives pending writes a limited time to finish. Wait for `done` before treating a write as saved.

Use visible ASCII names of up to 128 bytes. Letter case is ignored, so `Notes` and `notes` replace the same value. The [output folder](#output-folders) name restrictions apply to each name, and separators are forbidden. Each document can hold 512 KiB. The component may keep 128 documents totaling at most 8 MiB. See the [limits](../reference/limits.md) for the SDK constants.

The host keeps all document names and bytes in one file beside the component or package directory. Move both companion files when you move the mod yourself.

| Mod | Settings | Documents |
| --- | --- | --- |
| Component file `notes.wasm` | `notes.settings.json` | `notes.wasm.documents` |
| Package directory `notes` | `notes.settings.json` | `notes.package.documents` |

Components that differ only by extension share a settings file but keep separate documents. Marketplace updates transfer documents along with settings. Reinstalling at the same path reuses surviving companions.

Removing a mod through the library also removes its documents and any settings it alone uses. If a locked file prevents removal, close the program using it and try again. If the mod is already gone when cleanup fails, the error gives the path to the hidden recovery folder. After an interrupted removal, look beside the mod for a folder starting with `.removing-`. Files there keep their original names. Check them before deleting the folder.


## Writing settings that survive your own updates

Treat the loaded string as untrusted input from an older version of your mod:

- Parse defensively. An empty or malformed string means "use defaults", not "trap" — a trap quarantines the mod, as [How mods run](how-mods-run.md) describes.
- Carry a version field and reject or migrate versions you do not understand. Supply defaults for missing fields and fall back to a clean state when a version is unsupported.
- Encode incrementally if your document is large. Serializing a big settings tree in one frame callback can overrun the fuel budget; check `budget::remaining-fuel` and advance the encoding over several callbacks, the pattern described in [How mods run](how-mods-run.md).

## What survives what

| Event | Guest memory | Settings |
| --- | --- | --- |
| Reload with a valid component | Reset (`init` runs again) | Preserved |
| Reload with an invalid component | Previous instance keeps running | Preserved |
| Connection change | Fresh guest | Preserved |
| Dimension transfer, same connection | Kept | Preserved |
| Quarantine | Instance stopped, outputs cleared | Last successful save stands |

Load settings in `init`, keep the working copy in your own state, and save when something changes rather than every frame. Saving stages a write on a single coalescing persistence lane, so frequent saves are merged — but each one still has to fit the callback that stages it.

## Output folders

With the `files` grant, a mod can fill folders in the player's home folder with files. It can only write: there is no way to read, list, rename or delete anything.

The player chooses each folder with a command. The `files` grant is a list of slash commands, such as `{"files":["mymod"],"chat":true}`, and the player sees their names before allowing it. When the player types `/mymod exports/today`, cancel the line in your [`handle-chat-send`](presentation.md#outgoing-chat) and call `files::open_folder("exports/today")` in the next `frame`. The folder must be the command's whole argument, spaces included; the player may also type it with a leading `~/`. No other text names a folder, including a command that server UI supplies or one completed from a suggestion, and each line you cancel replaces the folder the last one named. Folders already open stay open until the instance ends, which includes every connection change.

The host creates the folder. If it already exists, it opens only when a mod created it before, so a mod never touches the player's own files. Folders that programs start from are refused even when they do not exist yet: `Library`, `AppData` and `bin` in the home folder, and `PowerShell` and `WindowsPowerShell` anywhere. Delete its `.cinnabar-mod-folder` file to stop mods writing there. Paths use `/` and at most `MAX_PATH_BYTES` bytes; hidden, parent, reserved and non-portable names and names with `~` are refused, and links are never followed.

`files::write` names an open folder, a file inside it and a mode: `create` keeps an existing file, and a new one appears only once it is complete; `append` adds to a file's end. Requests are staged during the callback and queued when it succeeds, then run in order on a background thread. Poll `files::read_folder` for the state, the bytes still waiting and the bytes written:

- One `write` carries at most `MAX_FILE_WRITE_BYTES`. A larger one fails, and one over 1 MiB traps. Split longer data over several appends.
- At most `MAX_PENDING_FILE_BYTES` in `MAX_PENDING_FILE_REQUESTS` requests may wait for the disk. A request that would exceed either limit returns an error and queues nothing, so keep the data and try again in a later frame.
- A new folder or a write that would leave less than `MIN_FREE_DISK_BYTES` (512 MiB) free on the disk fails.
- A failure, such as a nearly full disk, sets `failed` with the reason and drops the folder's later writes. Opening the folder again retries it. Do not assume a write in the failed folder happened.
- Queued writes can be lost if the client exits, so use a format that tolerates a missing end.

## Package files are read-only

Separately from settings, the `assets` interface (`cinnabar:world-draw/assets`) reads immutable files supplied by the host: `read`, `length`, and `read-range` for streaming a large file across callbacks. It requires `world_draw`; reads share the drawing call and byte budgets. The paired client-part host supplies its verified bundle assets, but the personal-component and directory-package loaders currently supply no files to this interface: even with the grant, their reads return an unowned-asset error. Assets are for data your mod ships, not for anything the mod writes. See the [assets reference](../reference/world-draw-assets.md).

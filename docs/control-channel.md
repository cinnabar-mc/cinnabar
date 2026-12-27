# Control channel

`-control-status` binds a local JSON-RPC 2.0 endpoint (4-byte big-endian length frames, one request per
connection). Every result carries `schema_version: 1`. Errors are sanitized: fixed messages, never paths or
upstream text. Rust clients: `crates/bridge`, re-exported by `protocol::launcher_control` and
`protocol::world_control`.

| Method | Params | Result |
| --- | --- | --- |
| `status.v1` | none | lifecycle, pack admission, optional `transfer` |
| `pack_application.v1` | `attempt_id`, `applied` | status |
| `local_world.v1` | the launcher's open world, see `docs/local-worlds.md` | empty |
| `world_invite.v1` | `xuid` | empty; invites a friend to the hosted local world |
| `realms_list.v1` | none | `realms: [{name, state, target, address?}]` |
| `realm_leave.v1` | `realm_id` (positive) | empty; removes the account from a Realm it joined |
| `friends_list.v1` | none | `friends: [{gamertag, xuid, world_name, members, max_members, handle_id?, address?}]` |
| `connect.v1` | `kind` = `server` (`host:port`), `realm` (id), `friend` (xuid); `value` | empty; next client connection dials it |
| `account_status.v1` | none | `account` |
| `sign_out.v1` | none | `account`; deletes cached tokens |
| `events.v1` | none | `auth`, `disconnect?`, `transfer?`, `pack_download?`, `cinnabar_release?` |
| `featured_servers.v1` | none | `servers: [{name, address, caption, description?, news_title?, news?, logo, screenshots, games}]` |
| `profile.v1` | none | `profile: {gamertag, xuid, gamerpic, real_name?, presence_text?, gamerscore, friends, followers}` |
| `home.v1` | none | `home: {messages, inbox, treatments, realm_invites, persona_head}` |
| `message_event.v1` | `event_type`, `instance_id?`, `report_id?`, `button_id?` | empty |
| `ping.v1` | `addresses` (at most 64) | `servers: [{address, online, players, max_players, ping_ms, motd?, avatar_url?}]` |
| `cinnabar_api.v1` | `client_version`, `channel`, `visible` | empty; see `docs/cinnabar-api.md` |
| `cinnabar_lookup.v1` | `xuids` (at most 128) | `cinnabar`: the visible Cinnabar players among them |

`ping.v1` returns `avatar_url` as a plain HTTPS URL when the NetherNet probe that supplied
the status advertises a valid [server avatar](server-avatars.md). The core resolves relative
URLs against that endpoint and omits invalid or missing values. A ping reply may use up to
1 MiB so a full batch can carry its avatar URLs.

Other artwork fields are `{url, path?}`: an HTTPS URL the client downloads and caches; `path` is set only
for persona art the core renders. Realms also
carry `owner`, `motd`, `world_type`, `online_players`, `max_players`, `days_left`, `expired`, `member`.
The service never reports `member`; the core sets it for a Realm whose `ownerUUID` is another
XUID than the signed-in account's, and leaves every Realm owned when that XUID is unavailable.
Feed sources: `docs/menus-services.md`.

`account` / `auth`: `state` is `offline | signed_out | awaiting_code | signed_in | failed`, with
`verification_uri` and `user_code` while awaiting a code, `gamertag` and `xuid` when signed in, `reason` on
failure. `xuid` comes with the first `signed_in` when a cached token names the account, which needs no request
while the saved access token is valid.
`disconnect`: `{reason, message, sequence}` and `transfer`: `{host, port, sequence}` stay until the next
connection attempt begins; poll and compare `sequence`. `pack_download`: `{received_bytes, total_bytes}` while the
newest attempt downloads the server's packs (chunk bytes against the admitted offer).

Errors: `-32020` not signed in, `-32021` service unavailable, `-32022` invalid target, `-32023` launcher services
disabled, `-32024` Cinnabar lookup rate limited, `-32602` invalid params. Precedence for the next connection: pending server transfer, `connect.v1`
selection, open local world, `-upstream`. A local world that begins opening clears the selection and any pending
transfer.

Limits: after `sign_out.v1` the running core stops using the account; signing in again needs the device-code
flow (`-auth-events`) and a core restart. Catalog calls can take tens of seconds; requests are served concurrently.

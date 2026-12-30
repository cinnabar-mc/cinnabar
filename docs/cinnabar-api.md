# Cinnabar API

The account core (`-cinnabar-api`) keeps one optional WebSocket for release notices and Cinnabar
player badges. Signed-out clients stay offline. An API outage does not stop gameplay or the
normal signed-manifest update checks. `core/cinnabarapi/schema/v1.json` pins the server contract;
new v1 fields are optional, and unknown fields and message types are ignored.

**Sent:** app version, signed-manifest build number, update channel and visibility; a Minecraft
multiplayer token bound to a proof key; in release packages, a proof of the build; and XUID batches from the current server's player list.
The socket connects before a token is minted. The key and token are reused until near expiry,
and each handshake signs a fresh challenge. Tokens, challenges and lookup contents are not logged.
Server addresses are never sent, but roster lookups can reveal which players share a server.

**Website linking.** On an explicit submission in Settings → Account, the local
`cinnabar_link.v1` call checks the expected signed-in Xbox account. On Windows the
control endpoint uses loopback TCP, so the launcher passes a separate key to each account core through
the child environment. AES-GCM protects the request and reply. The core accepts each sequence
at most once, and the two directions use distinct nonces. The key stays off the socket.
The core sends
only `account_link` and the one-time code through its authenticated connection.
The API derives the identity from that connection and confirms with `account_link_result`.
One attempt can be outstanding per connection. An unanswered request closes the socket
because a late answer has no request ID. The client never resends the code automatically.
Leaving the page drops the local reply but cannot undo a request already sent.
Use the website to check the result or unlink.

**Visibility:** Settings → Privacy (also under General) → **Show me as a Cinnabar player** is on by
default and changes live. Turning it off removes your visibility from the API immediately; other
clients' badges can remain until their cached answers expire. A badge means the account uses
Cinnabar, rather than proving its client or showing exact online status. The service retains
visibility briefly after a disconnect, as described in its Privacy documentation. You can still
look up badges while hidden.

**Lookups:** the server advertises its batch limit, XUID budget, answer lifetime, keepalive interval
and reconnect cap. Older servers use the pinned v1 defaults. New joiners are queued promptly;
refreshes coalesce older answers and drain each round before requeuing refreshed players, so small
negotiated batches still reach the roster's tail. Positive badges expire even if a refresh fails.
Changing server sessions clears the cache and rejects older replies; departed XUIDs are pruned.

**Server directory:** Play → Servers shows partner rows and Popular on Cinnabar from
`GET /v1/servers`. The client revalidates it with its ETag every ten minutes, and at once when the
API sends `servers_changed`. The last good copy is cached on disk and stays in place during an
outage; the tab never waits for the request. Every partner row says whether it is sponsored, a
partner or a Cinnabar pick, and none is selected for the player. Popular shows ranks only and stays
hidden while the API publishes none.

**Play on listed servers:** the client matches the current destination against that directory on
the device and sends `server_play` with only the listing's ID, or `null` when play ends. A listed
server counts however the player joined it, including from their own saved servers. Any other
server matches nothing, so nothing about it is sent, and the core refuses any value that is not
shaped like a directory ID, which rules out IPs and full host names. `placed` marks play that began
from a partner row; it is kept across transfers and earns no popularity. Settings → Privacy →
**Count my play on listed servers** is on by default; turning it off ends the current report at
once. Nothing is reported while the player is hidden.

**Contributors:** a lookup answer can also mark reported players as contributors. Their badge
is then the gem in a gold setting, with a brief sparkle every four seconds, on name tags and in the tab
list. The mark arrives and expires with its answer; servers that omit it change nothing.

**Unverified builds:** release CI stamps each package with a key of its own, and the core answers the
sign-in challenge with it too (`core/cinnabarapi/release_proof.go`). A lookup answer can mark reported
players whose build sent no valid proof, or one older than the API trusts. Their gem is then grey, also
for contributors. Every build from source is unverified, so the grey gem does not mean cheating. The key can
be extracted from a package and a modified client can stay disconnected, so neither badge proves anything
and servers must not rely on it. A missing proof never affects sign-in, play or updates.

**Retries and updates:** HTTP 429 and close code 4429 impose a minimum retry delay, with additional
jitter. Server disconnects spread reconnects across 30 seconds. Repeated invalid-frame rejections
park the API connection until restart. Release pushes schedule a signed-manifest check within five
minutes; if the manifest still predates the announcement, a few delayed retries allow publication
caches to catch up. Release notices include the build and are sent only after publishing a changed,
signed manifest. Packaging rejects placeholder API origins.

**Shared emotes:** the client reports up to 128 nearby player identities and local custom
playback over the same authenticated connection. The API relays starts, phases and stops only
when both clients report each other nearby. The visibility option controls publishing.
Changing worlds clears watches and received playback. Unknown clips are skipped, and each
received dance expires after at most 15 seconds without renewal. Disconnects and visibility
opt-out stop playback immediately when delivered. Server addresses and names are not sent.
This requires the API's optional `emote_state`/`emote` extension; older API servers simply
ignore the updates. Local playback works while the API is unavailable.

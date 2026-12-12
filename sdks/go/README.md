# Cinnabar Go server SDK

Package `policy` lets any Go server turn off Cinnabar client features, mod modules
and mods for a player. It uses only the standard library and works with any
Bedrock server that can send a `ScriptMessage`.

```sh
go get github.com/cinnabar-mc/cinnabar/sdks/go@<commit>
```

## Use

Create one `Sender` per client connection and keep it until the connection closes.
With Gophertunnel:

```go
import policy "github.com/cinnabar-mc/cinnabar/sdks/go"

sender := policy.NewSender(func(channel string, payload []byte) error {
	return conn.WritePacket(&packet.ScriptMessage{Identifier: channel, Data: payload})
})

err := sender.Send(policy.Policy{
	DisabledFeatures: []string{"cinnabar:freelook", "cinnabar:snaplook"},
	DisabledModules:  map[string][]string{"cinnabar-client-mod": {"zoom"}},
	DisabledMods:     []string{"example:replay"},
	Reason:           "Ranked match",
})

err = sender.Clear() // when the match ends
```

- Each `Send` replaces the whole previous policy; it never merges. List everything
  that should stay disabled.
- A policy only disables. `Clear` lifts what the server disabled and does not turn
  anything on.
- There is no reply. The SDK does not detect Cinnabar, list a player's mods or
  confirm that a policy was applied, so do not treat it as anticheat.
- A `Sender` numbers its messages from 1. If several processes write to the same
  client connection, such as servers behind a proxy, let one of them own the
  `Sender`, or use `Encode` with revisions that keep increasing across them.

`Send` and `Encode` return an error, without sending anything, when a policy breaks a
limit below.

## Wire format

The `ScriptMessage` identifier is `cinnabar:policy/v1` and its data is one UTF-8 JSON
object of at most 16 KiB. [testdata/policy.json](testdata/policy.json) is an example;
the encoder sends the same object without whitespace.

| Field | Value |
| --- | --- |
| `revision` | Required positive unsigned 64-bit integer, increasing within a connection |
| `disabled_features` | Optional array of feature IDs |
| `disabled_modules` | Optional object mapping a mod ID to an array of its local module IDs |
| `disabled_mods` | Optional array of mod IDs |
| `reason` | Optional plain text, at most 256 UTF-8 bytes |

IDs are 1 to 128 characters from `A-Z a-z 0-9 _ . : -`. Empty fields are left out and
`null` is never sent. A message with only `revision` clears the policy.

## Test

```sh
GOWORK=off go -C sdks/go test ./...
```

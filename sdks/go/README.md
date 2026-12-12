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
- Cinnabar versions without policy support ignore these messages.
- A `Sender` numbers its messages from 1. If several processes write to the same
  client connection, such as servers behind a proxy, let one of them own the
  `Sender`.

`Send` returns an error, without sending anything, when a policy breaks a limit in the
package documentation.

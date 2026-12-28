package proxy

import (
	"context"
	"encoding/json"
	"testing"
	"time"

	"github.com/sandertv/gophertunnel/minecraft"
	"github.com/sandertv/gophertunnel/minecraft/protocol/login"
	"golang.org/x/oauth2"
)

// A signed-in login reaches the server with retail's empty SelfSignedId; an offline login, and an
// offline retry built from the same session, keep the derived one.
func TestUpstreamLoginSelfSignedIDFollowsSignIn(t *testing.T) {
	const address = "play.example.net:19132"
	request := testSessionConnect(t)
	var input login.ClientData
	if err := json.Unmarshal(request.ClientData, &input); err != nil {
		t.Fatal(err)
	}
	input.ClientRandomID = 7
	input.DeviceID = "00112233445566778899aabbccddeeff"
	input.SelfSignedID = ""
	input.ExtraData = map[string]json.RawMessage{"FixtureClaim": json.RawMessage(`7`)}
	input.MarkClaims("ClientRandomId", "DeviceId", "SelfSignedId")
	request.ClientData, _ = json.Marshal(input)
	downstream, err := newSessionDownstream(request, nil)
	if err != nil {
		t.Fatal(err)
	}
	derived := login.DeriveSelfSignedID(input.ClientRandomID, string(input.DeviceID))
	account := oauth2.StaticTokenSource(&oauth2.Token{AccessToken: "unused"})
	for _, test := range []struct {
		name         string
		login, joins oauth2.TokenSource // the first login's account, and the one a transfer logs in with
		lanFallback  bool
		want         string
	}{
		{name: "signed in", login: account, want: ""},
		{name: "transfer from an offline host", joins: account, lanFallback: true, want: ""},
		{name: "offline", want: derived},
	} {
		t.Run(test.name, func(t *testing.T) {
			target := &resolvedUpstreamTarget{address: "lan/42", lanFallback: test.lanFallback}
			dialer := localHopDialer(target, address, newUpstreamDialerForAdmission(downstream, test.login, nil, nil, false), test.joins)
			dialer.TokenSource = nil // the claims are settled; the fixture server needs no account
			dialer.IdentityData = downstream.IdentityData()

			listener, network := newAdmissionTestListener(t, nil)
			received := make(chan login.ClientData, 1)
			go func() {
				defer close(received)
				if conn, err := listener.Accept(); err == nil {
					received <- conn.(*minecraft.Conn).ClientData()
					_ = conn.Close()
				}
			}()
			ctx, cancel := context.WithTimeout(t.Context(), 5*time.Second)
			defer cancel()
			if conn, err := dialer.DialContextNetwork(ctx, network, ""); err == nil {
				defer conn.Close()
			}
			_ = listener.Close()
			got, ok := <-received
			if !ok {
				t.Fatal("the server received no login")
			}
			if got.SelfSignedID != test.want {
				t.Fatalf("SelfSignedId = %q, want %q", got.SelfSignedID, test.want)
			}
			if string(got.ExtraData["FixtureClaim"]) != "7" {
				t.Fatal("the login lost an unknown claim")
			}
		})
	}
	if _, leaked := downstream.ClientData().ExtraData["SelfSignedId"]; leaked {
		t.Fatal("a signed-in login changed the session's claims")
	}
}

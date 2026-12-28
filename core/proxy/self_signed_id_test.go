package proxy

import (
	"context"
	"encoding/json"
	"log/slog"
	"slices"
	"testing"
	"time"

	"github.com/hashimthearab/rust-mcbe/core/authcache"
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

			got := receivedLogin(t, dialer)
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

// receivedLogin returns the client data a server decodes from dialer's login.
func receivedLogin(t *testing.T, dialer minecraft.Dialer) login.ClientData {
	t.Helper()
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
	return got
}

// Without a core device the client's claims are still sent sorted, with those a login adds to them.
func TestSessionLoginWithoutACoreDeviceSortsItsClaims(t *testing.T) {
	request := testSessionConnect(t)
	var fields map[string]json.RawMessage
	if err := json.Unmarshal(request.ClientData, &fields); err != nil {
		t.Fatal(err)
	}
	for _, name := range []string{"PlatformType", "SelfSignedId", "ProfileHash"} {
		delete(fields, name) // each is added by the login
	}
	fields["DeviceOS"], fields["PersonaPieces"] = json.RawMessage(`1`), json.RawMessage(`[]`)
	sorted, err := json.Marshal(fields)
	if err != nil {
		t.Fatal(err)
	}
	// A client may write its claims in any order.
	request.ClientData = append([]byte(`{"UnknownClaim":7,"TrustedSkin":false,`), sorted[1:]...)
	downstream, err := newSessionDownstream(request, nil)
	if err != nil {
		t.Fatal(err)
	}
	account := oauth2.StaticTokenSource(&oauth2.Token{AccessToken: "unused"})
	dialer := newUpstreamDialerForAdmission(downstream, account, nil, nil, false)
	dialer.ClientData.Nonce = "host-nonce"
	target := &resolvedUpstreamTarget{address: "play.example.net:19132"}
	dialer = localHopDialer(target, target.address, dialer, account)
	read := func(*authcache.Account, context.Context) (string, error) { return "persona", nil }
	claimProfileHash(t.Context(), &dialer.ClientData, nil, read, slog.New(slog.DiscardHandler))
	dialer.TokenSource = nil // the claims are settled; the fixture server needs no account
	dialer.IdentityData = downstream.IdentityData()

	got := receivedLogin(t, dialer)
	if !slices.IsSorted(got.ClaimOrder) {
		t.Errorf("login claims are not sorted: %v", got.ClaimOrder)
	}
	for _, name := range []string{"Nonce", "PlatformType", "ProfileHash", "SelfSignedId", "UnknownClaim"} {
		if !slices.Contains(got.ClaimOrder, name) {
			t.Errorf("the login lost %s", name)
		}
	}
}

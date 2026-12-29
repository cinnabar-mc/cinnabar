package proxy

import (
	"bytes"
	"context"
	"encoding/json"
	"errors"
	"log/slog"
	"net"
	"net/netip"
	"slices"
	"strings"
	"testing"

	"github.com/hashimthearab/rust-mcbe/core/authcache"
	"github.com/sandertv/gophertunnel/minecraft"
	"github.com/sandertv/gophertunnel/minecraft/protocol/login"
	"golang.org/x/oauth2"
)

// A failed read sends the explicit empty claim servers require, never a hash the client supplied.
func TestClaimProfileHashReplacesTheClientsClaim(t *testing.T) {
	for _, test := range []struct {
		claimed, hash string
		err           error
		want          string
	}{
		{"", "persona", nil, "persona"},
		{"", "", nil, ""},
		{"", "ignored", errors.New("unavailable"), ""},
		{"stale", "", errors.New("unavailable"), ""},
	} {
		var data login.ClientData
		if err := json.Unmarshal([]byte(`{"PersonaSkin":false,"ProfileHash":"`+test.claimed+`","SkinId":"skin"}`), &data); err != nil {
			t.Fatal(err)
		}
		read := func(*authcache.Account, context.Context) (string, error) { return test.hash, test.err }
		claimProfileHash(t.Context(), &data, nil, read, slog.New(slog.DiscardHandler))
		encoded, err := json.Marshal(data)
		if err != nil {
			t.Fatal(err)
		}
		var sent map[string]any
		if err := json.Unmarshal(encoded, &sent); err != nil {
			t.Fatal(err)
		}
		if sent["ProfileHash"] != test.want || !slices.IsSorted(data.ClaimOrder) {
			t.Errorf("claimed %q, read %q, %v: sent ProfileHash %v in %v", test.claimed, test.hash, test.err, sent["ProfileHash"], data.ClaimOrder)
		}
	}
}

// closedAccount fails every credential request at once.
func closedAccount(t *testing.T) *authcache.Account {
	t.Helper()
	account := authcache.NewAccount(t.Context(), "", oauth2.StaticTokenSource(&oauth2.Token{AccessToken: "unused"}), nil)
	if err := account.Close(); err != nil {
		t.Fatal(err)
	}
	return account
}

// transferringNetwork answers every dial with a server transfer.
type transferringNetwork struct{ minecraft.Network }

func (transferringNetwork) DialContext(context.Context, string) (net.Conn, error) {
	return nil, &minecraft.TransferError{Address: "remote.example", Port: 19132}
}

// A LAN host that takes only offline logins learns no persona, while the online server it transfers the
// player to gets the account's.
func TestTransferFromAnOfflineHostReadsThePersona(t *testing.T) {
	account := closedAccount(t)
	connections := newPreparedConnections("unused.invalid:19132", account, slog.New(slog.DiscardHandler))
	defer connections.shutdown()
	connections.addressNetwork = func() minecraft.Network { return transferringNetwork{} }
	reads := 0
	connections.profileHash = func(got *authcache.Account, _ context.Context) (string, error) {
		if reads++; got != account {
			t.Error("read another account's persona")
		}
		return "persona", nil
	}
	for hostOffline, want := range map[bool]int{false: 0, true: 1} {
		reads = 0
		connections.resolveTarget = func(context.Context) (*resolvedUpstreamTarget, error) {
			return &resolvedUpstreamTarget{address: "42", network: transferringNetwork{}, offline: true, hostOffline: hostOffline}, nil
		}
		if _, err := connections.connect(t.Context(), dialerTestDownstream{
			protocol: minecraft.DefaultProtocol, identity: login.IdentityData{DisplayName: "Player", Identity: "player"},
		}); err == nil {
			t.Fatal("connected without a server")
		}
		if reads != want {
			t.Errorf("host offline %v: read the persona %d times, want %d", hostOffline, reads, want)
		}
	}
}

// A join spends its wait for an account's persona once, however many servers it passes through. An account
// signed in between two of them never claims the previous one's.
func TestJoinReadsEachAccountsPersonaOnce(t *testing.T) {
	connections := newPreparedConnections("unused.invalid:19132", nil, slog.New(slog.DiscardHandler))
	defer connections.shutdown()
	first, second := closedAccount(t), closedAccount(t)
	reads := map[*authcache.Account]int{}
	connections.profileHash = func(account *authcache.Account, _ context.Context) (string, error) {
		reads[account]++
		if account == second {
			return "", context.DeadlineExceeded
		}
		return "first", nil
	}
	target := new(resolvedUpstreamTarget)
	for hop, step := range []struct {
		account *authcache.Account
		want    string
	}{{first, "first"}, {first, "first"}, {second, ""}, {second, ""}} {
		dialer := minecraft.Dialer{TokenSource: step.account, ClientData: login.ClientData{ProfileHash: "stale"}}
		if connections.claimPersona(t.Context(), target, &dialer); dialer.ClientData.ProfileHash != step.want {
			t.Errorf("hop %d claimed %q, want %q", hop, dialer.ClientData.ProfileHash, step.want)
		}
	}
	if reads[first] != 1 || reads[second] != 1 {
		t.Fatalf("read the personas %d and %d times, want once each", reads[first], reads[second])
	}
}

// Sessions served for a web relay look up the persona of the account they were given.
func TestSessionHandlerReadsThePersona(t *testing.T) {
	var log bytes.Buffer
	handler, err := NewSessionHandler(SessionHandlerConfig{
		Account: closedAccount(t), Dialer: policyDialer{}, AllowPeer: func(netip.Addr) bool { return false },
		Logger: slog.New(slog.NewTextHandler(&log, nil)),
	})
	if err != nil {
		t.Fatal(err)
	}
	defer handler.Close()
	prepared := handler.server.prepared
	prepared.resolveTarget = func(context.Context) (*resolvedUpstreamTarget, error) {
		return &resolvedUpstreamTarget{address: "entry.example:19132", network: minecraft.NetherNetHTTP{}}, nil
	}
	if _, err := prepared.connect(t.Context(), dialerTestDownstream{protocol: minecraft.DefaultProtocol}); err == nil {
		t.Fatal("connected with a closed account")
	}
	if !strings.Contains(log.String(), "joining without the persona profile hash") {
		t.Fatalf("the join never asked for the account's persona: %s", log.String())
	}
}

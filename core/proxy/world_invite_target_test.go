package proxy

import (
	"errors"
	"fmt"
	"log/slog"
	"strings"
	"testing"
	"time"

	"github.com/google/uuid"
	"github.com/hashimthearab/rust-mcbe/core/catalog"
	"github.com/hashimthearab/rust-mcbe/core/internal/bridgecontract"
	"github.com/hashimthearab/rust-mcbe/core/internal/testxbox"
	"github.com/sandertv/gophertunnel/minecraft/p2p"
	"github.com/sandertv/gophertunnel/minecraft/protocol/login"
)

// inviteOnly is a service whose world no listing offers, and the invite to it.
func inviteOnly(fail bool) (*friendService, testxbox.Invite) {
	peer := testxbox.Peer()
	peer.BroadcastSetting = p2p.BroadcastSettingInviteOnly
	invite := testxbox.Invite{
		Handle: uuid.New(), Sender: "456", Title: "896928775",
		Sent: time.Now(), Expiry: time.Now().Add(time.Hour),
	}
	return &friendService{worlds: []p2p.World{peer}, invites: []testxbox.Invite{invite}, fail: fail}, invite
}

// inviteAddress is the menu address of the fixture's only invite, as a core that never listed it
// receives it.
func inviteAddress(invite testxbox.Invite) string {
	return worldInviteTargetPrefix + catalog.WorldInviteID("123", invite.Handle)
}

func TestWorldInviteJoinsAnInviteOnlyWorldAndLeavesBeforeClosingXbox(t *testing.T) {
	service, invite := inviteOnly(false)
	target, err := friendTargets(t, service).resolveWorldInviteTarget(t.Context(), inviteAddress(invite), nil, slog.New(slog.DiscardHandler))
	if err != nil {
		t.Fatal(err)
	}
	var data login.ClientData
	target.clientData(&data)
	if data.Nonce != "fixture-nonce" || target.address != service.worlds[0].SupportedConnections[0].Address() {
		t.Errorf("wrong login nonce %q or address %q", data.Nonce, target.address)
	}
	if data.ServerAddress != "" || strings.Contains(target.address, invite.Handle.String()) {
		t.Errorf("login names the invite: %q, %q", data.ServerAddress, target.address)
	}
	if target.friendDestination != "" {
		t.Errorf("a private invite reported %q, which friends may follow", target.friendDestination)
	}
	if err := target.close(); err != nil {
		t.Fatal(err)
	}
	if got := fmt.Sprint(service.observed()); got != "[subscribe join leave unsubscribe]" {
		t.Fatalf("lifecycle = %s", got)
	}
}

// The join request's URL holds the handle, and so would its error.
func TestAFailedWorldInviteNeverNamesItsHandle(t *testing.T) {
	service, invite := inviteOnly(true)
	target, err := friendTargets(t, service).resolveWorldInviteTarget(t.Context(), inviteAddress(invite), nil, slog.New(slog.DiscardHandler))
	if err == nil || target != nil {
		t.Fatalf("target = %+v, err = %v", target, err)
	}
	if !strings.Contains(err.Error(), "404") {
		t.Errorf("error lost its cause: %v", err)
	}
	for cause := err; cause != nil; cause = errors.Unwrap(cause) {
		if strings.Contains(strings.ToLower(fmt.Sprintf("%v %+v", cause, cause)), invite.Handle.String()) {
			t.Fatalf("error names the handle: %v", cause)
		}
	}
}

func TestAnUnknownWorldInviteIsUnavailable(t *testing.T) {
	service, invite := inviteOnly(false)
	invite.Handle = uuid.New()
	_, err := friendTargets(t, service).resolveWorldInviteTarget(t.Context(), inviteAddress(invite), nil, slog.New(slog.DiscardHandler))
	if !errors.Is(err, catalog.ErrWorldInviteUnavailable) || len(service.observed()) != 0 {
		t.Fatalf("err = %v, events = %v", err, service.observed())
	}
}

func TestWorldInvitesRequireAnAccount(t *testing.T) {
	address := bridgecontract.WorldInviteTargetPrefix + "0123456789abcdef"
	if _, err := resolveUpstreamTarget(t.Context(), address, nil, slog.Default(), nil, nil); err == nil || !strings.Contains(err.Error(), "Microsoft session") {
		t.Fatalf("signed-out invite: %v", err)
	}
}

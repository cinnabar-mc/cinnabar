package control

import (
	"context"
	"encoding/json"
	"strings"
	"testing"

	"github.com/hashimthearab/rust-mcbe/core/internal/bridgecontract"
)

type stubInvites struct {
	stubServices
	invites   []bridgecontract.WorldInvite
	dismissed string
}

func (s *stubInvites) ListWorldInvites(context.Context) ([]bridgecontract.WorldInvite, error) {
	return s.invites, s.err
}

func (s *stubInvites) DismissWorldInvite(_ context.Context, id string) error {
	s.dismissed = id
	return s.err
}

func TestWorldInvitesAreListedAndDismissed(t *testing.T) {
	stub := &stubInvites{invites: []bridgecontract.WorldInvite{{ID: "0123456789abcdef", Gamertag: "Alex", XUID: "1", ExpiresAt: 60}}}
	dir := startServices(t, NewStore(), stub)
	var result worldInvitesResultV1
	if reply := rpc(t, dir, methodWorldInvites, ""); reply.Error != nil || json.Unmarshal(reply.Result, &result) != nil ||
		result.SchemaVersion != 1 || len(result.Invites) != 1 || result.Invites[0] != stub.invites[0] {
		t.Fatalf("invites = %+v / %+v", result, reply.Error)
	}
	if reply := rpc(t, dir, methodDismissWorldInvite, `{"id":"0123456789abcdef"}`); reply.Error != nil || stub.dismissed != "0123456789abcdef" {
		t.Fatalf("dismissed %q / %+v", stub.dismissed, reply.Error)
	}
	for method, params := range map[string]string{methodWorldInvites: `{"id":"1"}`, methodDismissWorldInvite: `{}`} {
		if reply := rpc(t, dir, method, params); reply.Error == nil || reply.Error.Code != bridgecontract.RPCInvalidParams {
			t.Errorf("%s accepted %s: %+v", method, params, reply.Error)
		}
	}
	stub.invites = nil
	if raw := string(call(t, dir, methodWorldInvites, "")); !strings.Contains(raw, `"invites":[]`) {
		t.Fatalf("empty invites = %s", raw)
	}
	stub.err = ErrSignedOut
	for method, params := range map[string]string{methodWorldInvites: "", methodDismissWorldInvite: `{"id":"0123456789abcdef"}`} {
		if reply := rpc(t, dir, method, params); reply.Error == nil || reply.Error.Code != codeSignedOut {
			t.Errorf("%s signed out: %+v", method, reply.Error)
		}
	}
}

func TestWorldInvitesConnectByKindAndFitOneFrame(t *testing.T) {
	stub := &stubInvites{invites: make([]bridgecontract.WorldInvite, 50)}
	for i := range stub.invites {
		stub.invites[i].Gamertag = strings.Repeat("g", MaxFrameLen/25)
	}
	dir := startServices(t, NewStore(), stub)
	var result worldInvitesResultV1
	if reply := rpc(t, dir, methodWorldInvites, ""); reply.Error != nil || json.Unmarshal(reply.Result, &result) != nil ||
		len(result.Invites) == 0 || len(result.Invites) >= len(stub.invites) {
		t.Fatalf("kept %d invites, err = %+v", len(result.Invites), reply.Error)
	}
	if reply := rpc(t, dir, methodConnect, `{"kind":"world_invite","value":"0123456789abcdef"}`); reply.Error != nil ||
		stub.kind != TargetWorldInvite || stub.value != "0123456789abcdef" {
		t.Fatalf("connect %s %s: %+v", stub.kind, stub.value, reply.Error)
	}
}

package launcher

import (
	"context"
	"errors"
	"testing"

	"github.com/hashimthearab/rust-mcbe/core/authcache"
	"github.com/hashimthearab/rust-mcbe/core/control"
	"github.com/hashimthearab/rust-mcbe/core/internal/bridgecontract"
)

const inviteID = "0123456789abcdef"

func TestWorldInvitesNeedTheActiveAccount(t *testing.T) {
	account := testAccount()
	t.Cleanup(func() { _ = account.Close() })
	for _, signedIn := range []bool{false, true} {
		src := account
		if !signedIn {
			src = nil
		}
		f := newFixture(t, src)
		var dismissed []string
		f.service.cfg.WorldInvites = func(_ context.Context, got *authcache.Account) ([]bridgecontract.WorldInvite, error) {
			if got != account {
				t.Errorf("listed account %p", got)
			}
			return []bridgecontract.WorldInvite{{ID: inviteID}}, nil
		}
		f.service.cfg.DismissWorldInvite = func(_ context.Context, _ *authcache.Account, id string) error {
			dismissed = append(dismissed, id)
			return nil
		}
		invites, listErr := f.service.ListWorldInvites(t.Context())
		dismissErr := f.service.DismissWorldInvite(t.Context(), inviteID)
		target, targetErr := f.service.Target(t.Context(), control.TargetWorldInvite, inviteID)
		if !signedIn {
			for _, err := range []error{listErr, dismissErr, targetErr} {
				if !errors.Is(err, control.ErrSignedOut) {
					t.Errorf("signed out: %v", err)
				}
			}
			continue
		}
		if err := errors.Join(listErr, dismissErr, targetErr); err != nil || len(invites) != 1 || len(dismissed) != 1 || target != "world_invite/"+inviteID {
			t.Fatalf("invites = %v, dismissed = %v, target = %q, err = %v", invites, dismissed, target, err)
		}
		for _, bad := range []string{"", "friend", "4fc10100-5f7a-4470-899b-280835760c07"} {
			if err := f.service.DismissWorldInvite(t.Context(), bad); !errors.Is(err, control.ErrInvalidTarget) {
				t.Errorf("dismissed %q: %v", bad, err)
			}
			if _, err := f.service.Target(t.Context(), control.TargetWorldInvite, bad); !errors.Is(err, control.ErrInvalidTarget) {
				t.Errorf("target %q: %v", bad, err)
			}
		}
	}
}

func TestWorldInvitesOfAnAccountThatLeftAreDiscarded(t *testing.T) {
	account := testAccount()
	t.Cleanup(func() { _ = account.Close() })
	f := newFixture(t, account)
	f.service.cfg.WorldInvites = func(context.Context, *authcache.Account) ([]bridgecontract.WorldInvite, error) {
		f.service.signedOut.Store(true)
		return []bridgecontract.WorldInvite{{ID: inviteID}}, nil
	}
	if invites, err := f.service.ListWorldInvites(t.Context()); !errors.Is(err, control.ErrSignedOut) || invites != nil {
		t.Fatalf("invites = %v, err = %v", invites, err)
	}
}

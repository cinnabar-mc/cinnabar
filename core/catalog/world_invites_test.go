package catalog

import (
	"encoding/json"
	"errors"
	"net/http"
	"slices"
	"strings"
	"testing"
	"time"

	"github.com/df-mc/go-xsapi/v2"
	"github.com/google/uuid"
	"github.com/hashimthearab/rust-mcbe/core/authcache"
	"github.com/hashimthearab/rust-mcbe/core/internal/bridgecontract"
	"github.com/hashimthearab/rust-mcbe/core/internal/testxbox"
)

const (
	androidTitle = "1739947436"
	windowsTitle = "896928775"
	consoleTitle = "1828326430"
	otherGame    = "1234567890"
)

// inboxService is an Xbox inbox whose groups a test changes between reads.
type inboxService struct {
	groups  [][]testxbox.Invite
	fail    bool
	reads   int
	deleted []string
}

func (s *inboxService) ServeHTTP(w http.ResponseWriter, r *http.Request) {
	switch {
	case s.fail:
		http.Error(w, "fixture failed", http.StatusBadGateway)
	case r.Method == http.MethodGet && r.URL.Path == "/users/123/inbox":
		s.reads++
		query := r.URL.Query()
		if query.Get("subscriptionCategory") != "Microsoft.Xbox.Multiplayer" || query.Get("subscriptionType") != "GameInvites" {
			http.Error(w, "wrong filter", http.StatusBadRequest)
			return
		}
		testxbox.Inbox(w, s.groups...)
	case r.Method == http.MethodPost && r.URL.Path == "/users/123/inbox/subscriptions/batch":
		var body struct {
			UpdateType string
			Items      []struct{ SubscriptionId string } `json:"items"`
		}
		_ = json.NewDecoder(r.Body).Decode(&body)
		for _, item := range body.Items {
			s.deleted = append(s.deleted, body.UpdateType+" "+item.SubscriptionId)
		}
	default:
		http.Error(w, "unexpected fixture request", http.StatusNotFound)
	}
}

func invite(sender, title string, age time.Duration) testxbox.Invite {
	now := time.Now()
	return testxbox.Invite{Handle: uuid.New(), Sender: sender, Title: title, Sent: now.Add(-age), Expiry: now.Add(time.Hour)}
}

func senders(invites []bridgecontract.WorldInvite) string {
	var names []string
	for _, invite := range invites {
		names = append(names, invite.Gamertag)
	}
	return strings.Join(names, " ")
}

func mustList(t *testing.T, w *worldInvites, account *authcache.Account, xbl *xsapi.Client) []bridgecontract.WorldInvite {
	t.Helper()
	invites, err := w.list(t.Context(), account, xbl)
	if err != nil {
		t.Fatal(err)
	}
	return invites
}

// Every platform invites with its own title, but other games' invites share the inbox.
func TestWorldInvitesKeepLiveBedrockInvitesOfEveryPlatform(t *testing.T) {
	expired := invite("4", androidTitle, time.Minute)
	expired.Expiry = time.Now().Add(-time.Second)
	endless := invite("5", "", 4*time.Minute)
	endless.Expiry = time.Time{}
	noHandle := invite("6", androidTitle, time.Minute)
	noHandle.Handle = uuid.Nil
	android := invite("1", androidTitle, 3*time.Minute)
	service := &inboxService{groups: [][]testxbox.Invite{
		{android, android}, {invite("2", windowsTitle, time.Minute)}, {invite("3", consoleTitle, 2*time.Minute)},
		{expired}, {endless}, {noHandle}, {invite("7", otherGame, 0)},
	}}
	invites := mustList(t, new(worldInvites), nil, testxbox.New(t, service))
	if got := senders(invites); got != "Player2 Player3 Player1 Player5" {
		t.Fatalf("listed %q", got)
	}
	if invites[2].XUID != "1" || invites[2].ExpiresAt != uint64(android.Expiry.Unix()) || invites[3].ExpiresAt != 0 {
		t.Fatalf("invite details = %+v", invites)
	}
}

func TestWorldInviteIDsAreStablePrivateAndPerAccount(t *testing.T) {
	handle := uuid.New()
	id := WorldInviteID("123", handle)
	if id != WorldInviteID("123", handle) || id == WorldInviteID("124", handle) || id == WorldInviteID("123", uuid.New()) {
		t.Fatalf("ID %q is not stable per account and handle", id)
	}
	if !ValidWorldInviteID(id) || strings.Contains(strings.ReplaceAll(handle.String(), "-", ""), id) {
		t.Fatalf("ID %q is malformed or shows its handle", id)
	}
	for _, bad := range []string{"", id[1:], id + "00", strings.Repeat("G", 16), "ABCDEF0123456789", handle.String()} {
		if ValidWorldInviteID(bad) {
			t.Errorf("accepted ID %q", bad)
		}
	}
}

func TestOnlyASendersNewestInviteIsListed(t *testing.T) {
	older, newer := invite("1", androidTitle, time.Hour), invite("1", androidTitle, time.Minute)
	service := &inboxService{groups: [][]testxbox.Invite{{older}, {newer}}}
	xbl, store := testxbox.New(t, service), new(worldInvites)
	invites := mustList(t, store, nil, xbl)
	if len(invites) != 1 || invites[0].ID != WorldInviteID("123", newer.Handle) {
		t.Fatalf("listed %+v", invites)
	}
	if err := store.dismiss(t.Context(), nil, xbl, invites[0].ID); err != nil {
		t.Fatal(err)
	}
	service.groups = service.groups[:1]
	if invites := mustList(t, store, nil, xbl); len(invites) != 0 {
		t.Fatalf("dismissing the newest revealed %+v", invites)
	}
	if !slices.Equal(service.deleted, []string{"LastDeleted group-1", "LastDeleted group-0"}) {
		t.Fatalf("deleted %v", service.deleted)
	}
}

// Xbox deletes whole notifications, so one player's dismissal must not lose another's invite.
func TestDismissingKeepsAnotherPlayersInviteInTheSameNotification(t *testing.T) {
	first, second := invite("1", androidTitle, time.Minute), invite("2", androidTitle, time.Hour)
	service := &inboxService{groups: [][]testxbox.Invite{{first, second}}}
	xbl, store := testxbox.New(t, service), new(worldInvites)
	mustList(t, store, nil, xbl)
	if err := store.dismiss(t.Context(), nil, xbl, WorldInviteID("123", first.Handle)); err != nil || len(service.deleted) != 0 {
		t.Fatalf("deleted %v, err = %v", service.deleted, err)
	}
	if got := senders(mustList(t, store, nil, xbl)); got != "Player2" {
		t.Fatalf("listed %q", got)
	}
	if err := store.dismiss(t.Context(), nil, xbl, WorldInviteID("123", second.Handle)); err != nil || len(service.deleted) != 1 {
		t.Fatalf("deleted %v, err = %v", service.deleted, err)
	}
}

func TestAFailedDismissalStaysHidden(t *testing.T) {
	sent := invite("1", androidTitle, time.Minute)
	service := &inboxService{groups: [][]testxbox.Invite{{sent}}}
	xbl, store := testxbox.New(t, service), new(worldInvites)
	id := mustList(t, store, nil, xbl)[0].ID
	service.fail = true
	if err := store.dismiss(t.Context(), nil, xbl, id); err == nil {
		t.Fatal("failed dismissal reported success")
	}
	service.fail = false
	if invites := mustList(t, store, nil, xbl); len(invites) != 0 {
		t.Fatalf("listed %+v", invites)
	}
	if _, err := store.handle(t.Context(), nil, xbl, id); !errors.Is(err, ErrWorldInviteUnavailable) {
		t.Fatalf("dismissed invite joined: %v", err)
	}
}

func TestInviteHandlesReadTheInboxOnlyWhenNeededAndNeverExpired(t *testing.T) {
	sent := invite("1", androidTitle, time.Minute)
	service := &inboxService{groups: [][]testxbox.Invite{{sent}}}
	xbl, store := testxbox.New(t, service), new(worldInvites)
	id := WorldInviteID("123", sent.Handle)
	for range 2 { // A core that never listed invites reads the inbox once.
		if handle, err := store.handle(t.Context(), nil, xbl, id); err != nil || handle != sent.Handle || service.reads != 1 {
			t.Fatalf("handle = %v, reads = %d, err = %v", handle, service.reads, err)
		}
	}
	store.pending[0].expiry = time.Now().Add(-time.Second)
	service.groups = nil
	for _, gone := range []string{id, "bad"} {
		if _, err := store.handle(t.Context(), nil, xbl, gone); !errors.Is(err, ErrWorldInviteUnavailable) {
			t.Fatalf("%q: %v", gone, err)
		}
	}
	if service.reads != 2 {
		t.Fatalf("inbox reads = %d", service.reads)
	}
}

func TestAnotherAccountNeverSeesOldInvites(t *testing.T) {
	sent := invite("1", androidTitle, time.Minute)
	service := &inboxService{groups: [][]testxbox.Invite{{sent}}}
	xbl, store := testxbox.New(t, service), new(worldInvites)
	id := mustList(t, store, nil, xbl)[0].ID
	service.groups = nil
	next := new(authcache.Account)
	if _, err := store.handle(t.Context(), next, xbl, id); !errors.Is(err, ErrWorldInviteUnavailable) {
		t.Fatalf("another account used the old handle: %v", err)
	}
	// A read still running for the old account must not replace the new account's invites.
	service.groups = [][]testxbox.Invite{{sent}}
	if err := store.refresh(t.Context(), nil, xbl); err == nil || len(store.pending) != 0 {
		t.Fatalf("late read stored %+v, err = %v", store.pending, err)
	}
}

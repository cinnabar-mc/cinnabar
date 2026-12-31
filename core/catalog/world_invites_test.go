package catalog

import (
	"context"
	"encoding/json"
	"errors"
	"fmt"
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
	"golang.org/x/oauth2"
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
	stamps  []time.Time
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
		testxbox.Inbox(w, r, s.groups...)
	case r.Method == http.MethodPost && r.URL.Path == "/users/123/inbox/subscriptions/batch":
		var body struct {
			UpdateType string
			Timestamp  time.Time
			Items      []struct{ SubscriptionId string } `json:"items"`
		}
		_ = json.NewDecoder(r.Body).Decode(&body)
		s.stamps = append(s.stamps, body.Timestamp)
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

// Every platform invites with its own title, but other games' invites share the inbox, so one that
// names no title proves nothing.
func TestWorldInvitesKeepLiveBedrockInvitesOfEveryPlatform(t *testing.T) {
	expired := invite("4", androidTitle, time.Minute)
	expired.Expiry = time.Now().Add(-time.Second)
	endless := invite("5", windowsTitle, 4*time.Minute)
	endless.Expiry = time.Time{}
	noHandle := invite("6", androidTitle, time.Minute)
	noHandle.Handle = uuid.Nil
	android := invite("1", androidTitle, 3*time.Minute)
	service := &inboxService{groups: [][]testxbox.Invite{
		{android, android}, {invite("2", windowsTitle, time.Minute)}, {invite("3", consoleTitle, 2*time.Minute)},
		{expired}, {endless}, {noHandle}, {invite("7", otherGame, 0)}, {invite("8", "", 0)},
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

// Left to its default, the inbox returns five invites of a notification and never deletes the rest.
func TestAGroupedNotificationListsAndDeletesEveryInvite(t *testing.T) {
	var group []testxbox.Invite
	for i := range 8 {
		group = append(group, invite(fmt.Sprint(i+1), androidTitle, time.Duration(i)*time.Minute))
	}
	service := &inboxService{groups: [][]testxbox.Invite{group}}
	xbl, store := testxbox.New(t, service), new(worldInvites)
	invites := mustList(t, store, nil, xbl)
	if len(invites) != len(group) {
		t.Fatalf("listed %q", senders(invites))
	}
	for i, listed := range invites {
		if len(service.deleted) != 0 {
			t.Fatalf("deleted the notification with %d invites left", len(invites)-i)
		}
		if err := store.dismiss(t.Context(), nil, xbl, listed.ID); err != nil {
			t.Fatal(err)
		}
	}
	if len(service.deleted) != 1 {
		t.Fatalf("deleted %v", service.deleted)
	}
}

// An invite that reaches the notification after the read must outlive the deletion.
func TestADismissalIsStampedWithTheInboxRead(t *testing.T) {
	sent := invite("1", androidTitle, time.Minute)
	service := &inboxService{groups: [][]testxbox.Invite{{sent}}}
	xbl, store := testxbox.New(t, service), new(worldInvites)
	before := time.Now()
	if err := store.dismiss(t.Context(), nil, xbl, WorldInviteID("123", sent.Handle)); err != nil || len(service.stamps) != 1 {
		t.Fatalf("stamps = %v, err = %v", service.stamps, err)
	}
	if stamp := service.stamps[0]; !stamp.Equal(store.read) || stamp.Before(before) {
		t.Fatalf("deleted up to %v, inbox read at %v", stamp, store.read)
	}
}

// Without a connection the newest invite can expire first, which must not uncover an older one.
func TestDismissingOfflineHidesTheSendersOlderInvites(t *testing.T) {
	account := authcache.NewAccount(t.Context(), "", oauth2.StaticTokenSource(&oauth2.Token{AccessToken: "x"}), nil)
	t.Cleanup(func() { _ = account.Close() })
	older, newer := invite("1", androidTitle, time.Hour), invite("1", androidTitle, time.Minute)
	other := invite("2", androidTitle, time.Minute)
	service := &inboxService{groups: [][]testxbox.Invite{{older}, {newer}, {other}}}
	xbl := testxbox.New(t, service)
	t.Cleanup(func() { sharedWorldInvites.adopt(nil) })
	mustList(t, &sharedWorldInvites, account, xbl)
	offline, cancel := context.WithCancel(t.Context())
	cancel()
	if err := DismissWorldInvite(offline, account, WorldInviteID("123", newer.Handle)); err == nil {
		t.Fatal("an offline dismissal reported success")
	}
	service.groups = [][]testxbox.Invite{{older}, {other}}
	if got := senders(mustList(t, &sharedWorldInvites, account, xbl)); got != "Player2" {
		t.Fatalf("listed %q", got)
	}
}

// Only names Xbox keeps unique may stand in for a missing XUID.
func TestInvitesWithoutAnXUIDGroupByUniqueGamertag(t *testing.T) {
	from := func(age time.Duration, actor map[string]any) testxbox.Invite {
		sent := invite("", androidTitle, age)
		sent.Actor = actor
		return sent
	}
	classic := []testxbox.Invite{
		from(1*time.Minute, map[string]any{"ClassicGamertag": "Alex"}), from(2*time.Minute, map[string]any{"ClassicGamertag": " ALEX "}),
	}
	modern := []testxbox.Invite{
		from(3*time.Minute, map[string]any{"UniqueModernGamertag": "Sam#1234"}), from(4*time.Minute, map[string]any{"UniqueModernGamertag": "Sam#1234"}),
	}
	unknown := []testxbox.Invite{
		from(5*time.Minute, map[string]any{"Name": "Robin"}), from(6*time.Minute, map[string]any{"Name": "Robin"}),
		from(7*time.Minute, map[string]any{}), from(8*time.Minute, map[string]any{}),
	}
	service := &inboxService{groups: [][]testxbox.Invite{classic, modern, unknown}}
	xbl, store := testxbox.New(t, service), new(worldInvites)
	invites := mustList(t, store, nil, xbl)
	if got := senders(invites); got != "Alex Sam#1234 Robin Robin Xbox player Xbox player" {
		t.Fatalf("listed %q", got)
	}
	for _, listed := range []int{0, 2} {
		if err := store.dismiss(t.Context(), nil, xbl, invites[listed].ID); err != nil {
			t.Fatal(err)
		}
	}
	if got := senders(mustList(t, store, nil, xbl)); got != "Sam#1234 Robin Xbox player Xbox player" {
		t.Fatalf("after dismissing one Alex and one Robin: %q", got)
	}
}

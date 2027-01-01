package launcher

import (
	"context"
	"errors"
	"fmt"
	"io"
	"os"
	"path/filepath"
	"strings"
	"testing"
	"time"

	"github.com/google/uuid"
	"github.com/hashimthearab/rust-mcbe/core/authcache"
	"github.com/hashimthearab/rust-mcbe/core/catalog"
	"github.com/hashimthearab/rust-mcbe/core/control"
	"github.com/hashimthearab/rust-mcbe/core/proxy"
	"github.com/sandertv/gophertunnel/minecraft/realms"
	"github.com/sandertv/gophertunnel/minecraft/service/gatherings"
	"golang.org/x/oauth2"
)

// testAccount is an account runtime without persistence; injected fetchers never touch it.
func testAccount() *authcache.Account {
	return authcache.NewAccount(context.Background(), "", oauth2.StaticTokenSource(&oauth2.Token{AccessToken: "x"}), nil)
}

type fixture struct {
	service   *Service
	store     *control.Store
	selector  *proxy.UpstreamSelector
	transfers *proxy.TransferState
	removed   []string
}

func newFixture(t *testing.T, source *authcache.Account) *fixture {
	t.Helper()
	f := &fixture{store: control.NewStore(), selector: new(proxy.UpstreamSelector), transfers: new(proxy.TransferState)}
	f.service = New(Config{
		Account: source, AuthCache: filepath.Join(t.TempDir(), "token.json"),
		Store: f.store, Selector: f.selector, Transfers: f.transfers,
		Realms: func(context.Context, *authcache.Account) ([]catalog.Realm, error) {
			return []catalog.Realm{{Name: "R", Target: "realm_id/1"}}, nil
		},
		Friends: func(context.Context, *authcache.Account) ([]catalog.Friend, error) {
			return []catalog.Friend{{XUID: "9"}}, nil
		},
		Gamertag: func(context.Context, *authcache.Account) (string, error) { return "Steve", nil },
		Remove:   func(path string) error { f.removed = append(f.removed, path); return nil },
	})
	return f
}

func TestConnectAndSessionTargetMapTargetsToProxySyntax(t *testing.T) {
	f := newFixture(t, testAccount())
	for _, test := range []struct{ kind, value, want string }{
		{control.TargetServer, " play.example.net:19132 ", "play.example.net:19132"},
		{control.TargetServer, "[::1]:19132", "[::1]:19132"},
		{control.TargetServer, "nethernet/jsonrpc/1234567890", "nethernet/jsonrpc/1234567890"},
		{control.TargetServer, " NetherNet/JSONRPC/5db3882f-99fe-4648-97dd-1b55492e1cc9 ", "NetherNet/JSONRPC/5db3882f-99fe-4648-97dd-1b55492e1cc9"},
		{control.TargetServer, "nethernet/http/play.example.net:19132", "nethernet/http/play.example.net:19132"},
		{control.TargetServer, "nethernet/http/[::1]:19132", "nethernet/http/[::1]:19132"},
		{control.TargetRealm, "12345", "realm_id/12345"},
		{control.TargetFriend, "2535428000000000", "friend_xuid/2535428000000000"},
		{control.TargetLAN, "12345", "lan/12345"},
	} {
		if err := f.service.Connect(context.Background(), test.kind, test.value); err != nil {
			t.Fatalf("Connect(%s, %q) = %v", test.kind, test.value, err)
		}
		if got, _ := f.selector.Target(); got != test.want {
			t.Fatalf("selected %q, want %q", got, test.want)
		}
		if got, err := f.service.SessionTarget(context.Background(), test.kind, test.value); err != nil || got != test.want {
			t.Fatalf("SessionTarget(%s, %q) = %q, %v; want %q", test.kind, test.value, got, err, test.want)
		}
	}
}

func TestConnectRejectsMalformedTargetsWithoutChangingSelection(t *testing.T) {
	f := newFixture(t, testAccount())
	_ = f.service.Connect(context.Background(), control.TargetServer, "keep.example:1")
	for _, test := range []struct{ kind, value string }{
		{control.TargetServer, "no-port"}, {control.TargetServer, "host:0"}, {control.TargetServer, "host:99999"},
		{control.TargetServer, "a b:1"}, {control.TargetServer, ":19132"}, {control.TargetRealm, "0"},
		{control.TargetServer, "nethernet/jsonrpc/"},
		{control.TargetServer, "nethernet/unsupported/1234567890"},
		{control.TargetServer, "nethernet/jsonrpc/not-an-id"},
		{control.TargetServer, "nethernet/jsonrpc/1234567890:19132"},
		{control.TargetServer, "nethernet/http/play.example.net"},
		{control.TargetServer, "nethernet/http/play.example.net:0"},
		{control.TargetRealm, "abc"}, {control.TargetFriend, "gamertag"}, {control.TargetLAN, "0"},
		{control.TargetLAN, "host:19132"}, {"other", "x"},
	} {
		if err := f.service.Connect(context.Background(), test.kind, test.value); !errors.Is(err, control.ErrInvalidTarget) {
			t.Fatalf("Connect(%s, %q) = %v, want invalid target", test.kind, test.value, err)
		}
	}
	if got, _ := f.selector.Target(); got != "keep.example:1" {
		t.Fatalf("selection changed to %q", got)
	}
}

// A LAN world joins without a Microsoft account, as addressed servers do.
func TestConnectSelectsLANWorldsSignedOut(t *testing.T) {
	f := newFixture(t, nil)
	if err := f.service.Connect(context.Background(), control.TargetLAN, "12345"); err != nil {
		t.Fatalf("Connect(lan) signed out = %v", err)
	}
	if got, _ := f.selector.Target(); got != "lan/12345" {
		t.Fatalf("selected %q, want lan/12345", got)
	}
}

func TestConnectClearsPendingTransfer(t *testing.T) {
	f := newFixture(t, testAccount())
	f.store.ObserveTransfer("next", 1)
	if err := f.service.Connect(context.Background(), control.TargetServer, "a.example:1"); err != nil {
		t.Fatal(err)
	}
	if f.store.Status().Transfer != nil {
		t.Fatal("explicit connect left the transfer pending")
	}
}

// A session's explicit target drops an abandoned transfer, so the next targetless Connect cannot
// follow it, while the shared selection stays as it was.
func TestSessionTargetClearsPendingTransferWithoutSelecting(t *testing.T) {
	f := newFixture(t, testAccount())
	_ = f.service.Connect(context.Background(), control.TargetServer, "keep.example:1")
	if err := f.transfers.Record(proxy.TransferTarget{Host: "b.example", Port: 2}); err != nil {
		t.Fatal(err)
	}
	f.store.ObserveTransfer("b.example", 2)
	target, err := f.service.SessionTarget(context.Background(), control.TargetRealm, "7")
	if err != nil || target != "realm_id/7" {
		t.Fatalf("SessionTarget() = %q, %v", target, err)
	}
	if _, pending := f.transfers.Pending(); pending || f.store.Status().Transfer != nil {
		t.Fatal("explicit session target left the transfer pending")
	}
	if got, _ := f.selector.Target(); got != "keep.example:1" {
		t.Fatalf("session target changed the shared selection to %q", got)
	}

	if err := f.transfers.Record(proxy.TransferTarget{Host: "b.example", Port: 2}); err != nil {
		t.Fatal(err)
	}
	cancelled, cancel := context.WithCancel(context.Background())
	cancel()
	if _, err := f.service.SessionTarget(cancelled, control.TargetServer, "a.example:1"); err == nil {
		t.Fatal("a cancelled resolution returned a target")
	}
	if _, pending := f.transfers.Pending(); !pending {
		t.Fatal("a cancelled resolution dropped the transfer")
	}
}

func TestAccountBoundOperationsNeedASession(t *testing.T) {
	f := newFixture(t, nil)
	if _, err := f.service.Realms(context.Background()); !errors.Is(err, control.ErrSignedOut) {
		t.Fatalf("Realms() = %v", err)
	}
	if _, err := f.service.Friends(context.Background()); !errors.Is(err, control.ErrSignedOut) {
		t.Fatalf("Friends() = %v", err)
	}
	if err := f.service.Connect(context.Background(), control.TargetRealm, "5"); !errors.Is(err, control.ErrSignedOut) {
		t.Fatalf("realm Connect() = %v", err)
	}
	if err := f.service.Connect(context.Background(), control.TargetServer, "a.example:1"); err != nil {
		t.Fatalf("server Connect() without account = %v", err)
	}
}

func TestSignOutRemovesCachesAndBlocksAccountCalls(t *testing.T) {
	f := newFixture(t, testAccount())
	f.store.SetAuth(control.AuthV1{State: control.AuthSignedIn, Gamertag: "Steve"})
	_ = f.service.Connect(context.Background(), control.TargetRealm, "5")
	if err := f.service.SignOut(); err != nil {
		t.Fatal(err)
	}
	if len(f.removed) != 2 || f.removed[0] != f.service.cfg.AuthCache || f.removed[1] == f.removed[0] {
		t.Fatalf("removed %v, want the token cache and its derived cache", f.removed)
	}
	if got := f.store.Auth(); got.State != control.AuthSignedOut || got.Gamertag != "" {
		t.Fatalf("auth = %+v", got)
	}
	if _, ok := f.selector.Target(); ok {
		t.Fatal("sign-out kept the account-bound selection")
	}
	if _, err := f.service.Realms(context.Background()); !errors.Is(err, control.ErrSignedOut) {
		t.Fatalf("Realms() after sign-out = %v", err)
	}
	if _, err := f.service.cfg.Account.PlayFab(context.Background()); !errors.Is(err, authcache.ErrAccountClosed) {
		t.Fatalf("sign-out left the account runtime open: %v", err)
	}
	f.service.PublishSignedIn(context.Background())
	if f.store.Auth().State != control.AuthSignedOut {
		t.Fatal("late sign-in publication overwrote the signed-out state")
	}
}

func TestSignOutToleratesMissingFilesAndReportsRealFailures(t *testing.T) {
	f := newFixture(t, testAccount())
	f.service.cfg.Remove = func(string) error { return os.ErrNotExist }
	if err := f.service.SignOut(); err != nil {
		t.Fatalf("missing cache files: %v", err)
	}
	f = newFixture(t, testAccount())
	f.service.cfg.Remove = func(string) error { return errors.New("/secret/path: permission denied") }
	if err := f.service.SignOut(); err == nil || strings.Contains(err.Error(), "/secret") {
		t.Fatalf("SignOut() = %v, want a failure", err)
	}
	if f.store.Auth().State != control.AuthSignedOut {
		t.Fatal("failed removal must still report signed out")
	}
}

func TestPublishSignedInIncludesGamertag(t *testing.T) {
	f := newFixture(t, testAccount())
	f.service.PublishSignedIn(context.Background())
	if got := f.store.Auth(); got.State != control.AuthSignedIn || got.Gamertag != "Steve" {
		t.Fatalf("auth = %+v", got)
	}
}

// A local world waits for its host's XUID, so it is published before the slower gamertag lookup, and
// a token rotation during a failing lookup must not take it back.
func TestPublishSignedInNamesTheAccountBeforeItsGamertag(t *testing.T) {
	const xuid = "2535400000000001"
	for _, test := range []struct{ name, before, after string }{
		{"cached token", xuid, xuid},
		{"first sign-in", "", xuid},
		{"token rotated during the lookup", xuid, ""},
	} {
		t.Run(test.name, func(t *testing.T) {
			f := newFixture(t, testAccount())
			known := test.before
			f.service.cfg.AccountXUID = func(context.Context, *authcache.Account) string { return known }
			var during control.AuthV1
			f.service.cfg.Gamertag = func(context.Context, *authcache.Account) (string, error) {
				during, known = f.store.Auth(), test.after
				return "", errors.New("Xbox is unreachable")
			}
			f.service.PublishSignedIn(context.Background())
			if during.XUID != test.before {
				t.Fatalf("auth during the gamertag lookup = %+v, want XUID %q", during, test.before)
			}
			if got := f.store.Auth(); got.State != control.AuthSignedIn || got.XUID != xuid {
				t.Fatalf("auth = %+v", got)
			}
		})
	}
}

func TestPublishSignedInDoesNotOutliveAccount(t *testing.T) {
	accountCtx, cancel := context.WithCancel(context.Background())
	defer cancel()
	account := authcache.NewAccount(accountCtx, "", oauth2.StaticTokenSource(&oauth2.Token{AccessToken: "x"}), nil)
	t.Cleanup(func() { _ = account.Close() })
	f := newFixture(t, account)
	f.store.SetAuth(control.AuthV1{State: control.AuthSignedOut})
	f.service.cfg.Gamertag = func(context.Context, *authcache.Account) (string, error) {
		cancel()
		return "Steve", nil
	}
	f.service.PublishSignedIn(context.Background())
	if got := f.store.Auth(); got.State != control.AuthSignedOut || got.Gamertag != "" {
		t.Fatalf("ended account published auth = %+v", got)
	}
}

// Screen feeds carry artwork URLs for the client to cache, and need an account.
func TestScreenFeedsCarryArtworkURLsAndNeedAnAccount(t *testing.T) {
	logo := catalog.Image{URL: "https://a.test/l.png"}
	service := New(Config{
		Account: testAccount(), ArtworkDir: t.TempDir(),
		Featured: func(context.Context, *authcache.Account) ([]catalog.FeaturedServer, error) {
			return []catalog.FeaturedServer{{Name: "S", Logo: logo}}, nil
		},
		Profile: func(context.Context, *authcache.Account) (catalog.Profile, error) {
			return catalog.Profile{Gamertag: "Steve"}, nil
		},
	})
	servers, err := service.FeaturedServers(context.Background())
	if err != nil || len(servers) != 1 || servers[0].Logo != logo {
		t.Fatalf("servers = %+v, err = %v", servers, err)
	}
	if profile, err := service.Profile(context.Background()); err != nil || profile.Gamertag != "Steve" {
		t.Fatalf("profile = %+v, err = %v", profile, err)
	}
	offline := New(Config{})
	if _, err := offline.FeaturedServers(context.Background()); !errors.Is(err, control.ErrSignedOut) {
		t.Fatalf("offline featured servers err = %v", err)
	}
}

func TestHomeCarriesMessageArtworkURLs(t *testing.T) {
	tile := catalog.Image{URL: "https://a.test/t.png"}
	service := New(Config{
		Account: testAccount(), ArtworkDir: t.TempDir(),
		Home: func(context.Context, *authcache.Account, *catalog.MessagingSession, string) (catalog.Home, error) {
			return catalog.Home{
				Messages: []catalog.Message{{ID: "m", Images: []catalog.MessageImage{{ID: "tile", Image: tile}}}},
			}, nil
		},
	})
	home, err := service.Home(context.Background())
	if err != nil || home.Messages[0].Images[0].Image != tile {
		t.Fatalf("home = %+v, err = %v", home, err)
	}
}

// A gathering is joined at connect time and its typed assignment picks the signaling.
func TestConnectJoinsGatheringsAtConnectTime(t *testing.T) {
	id := uuid.MustParse("5b0f2bd4-8a8e-4a6e-9d3c-0a1b2c3d4e5f")
	for _, test := range []struct {
		address gatherings.Address
		want    string
	}{
		{gatherings.Address{NetworkProtocol: realms.NetworkProtocolNetherNetJSONRPC, NetherNetID: "1234"}, "nethernet/jsonrpc/1234"},
		// NETHERNET probes host:port for HTTP signaling; any ID is unused.
		{gatherings.Address{NetworkProtocol: realms.NetworkProtocolNetherNet, NetherNetID: "1234", IPv4Address: "play.example.test", Port: 19132}, "nethernet/http/play.example.test:19132"},
		{gatherings.Address{NetworkProtocol: realms.NetworkProtocolNetherNet, IPv4Address: "play.example.test", Port: 19132}, "nethernet/http/play.example.test:19132"},
	} {
		f := newFixture(t, testAccount())
		var joined []uuid.UUID
		f.service.cfg.JoinGathering = func(_ context.Context, _ *authcache.Account, got uuid.UUID) (*gatherings.Address, error) {
			joined = append(joined, got)
			address := test.address
			return &address, nil
		}
		if err := f.service.Connect(context.Background(), control.TargetGathering, id.String()); err != nil {
			t.Fatal(err)
		}
		if got, _ := f.selector.Target(); got != test.want || len(joined) != 1 || joined[0] != id {
			t.Fatalf("target = %q joined = %v, want %q", got, joined, test.want)
		}
	}
	f := newFixture(t, testAccount())
	// DEFAULT, or no protocol, assigns a RakNet server, which nothing can join.
	for _, protocol := range []realms.NetworkProtocol{realms.NetworkProtocolDefault, ""} {
		f.service.cfg.JoinGathering = func(context.Context, *authcache.Account, uuid.UUID) (*gatherings.Address, error) {
			return &gatherings.Address{NetworkProtocol: protocol, IPv4Address: "203.0.113.7", Port: 19132}, nil
		}
		if err := f.service.Connect(context.Background(), control.TargetGathering, id.String()); err == nil {
			t.Fatalf("a %q assignment was selected", protocol)
		}
	}
	f.service.cfg.JoinGathering = func(context.Context, *authcache.Account, uuid.UUID) (*gatherings.Address, error) {
		return &gatherings.Address{NetworkProtocol: realms.NetworkProtocolNetherNet}, nil
	}
	if err := f.service.Connect(context.Background(), control.TargetGathering, id.String()); err == nil {
		t.Fatal("a NetherNet assignment without an ID or host was selected")
	}
	for _, assignment := range []*gatherings.Address{
		nil,
		{NetworkProtocol: realms.NetworkProtocolNetherNetJSONRPC},
		{NetworkProtocol: realms.NetworkProtocolNetherNetJSONRPC, NetherNetID: "invalid"},
		{NetworkProtocol: "unknown"},
	} {
		f.service.cfg.JoinGathering = func(context.Context, *authcache.Account, uuid.UUID) (*gatherings.Address, error) {
			return assignment, nil
		}
		if _, err := f.service.Target(t.Context(), control.TargetGathering, id.String()); err == nil {
			t.Fatalf("accepted invalid gathering assignment %+v", assignment)
		}
	}
	if err := f.service.Connect(context.Background(), control.TargetGathering, "not-a-uuid"); !errors.Is(err, control.ErrInvalidTarget) {
		t.Fatalf("malformed experience ID err = %v", err)
	}
}

func TestSignOutReportsLeaseFailureWithoutRemovingUnlockedCredentials(t *testing.T) {
	f := newFixture(t, testAccount())
	blocked := filepath.Join(t.TempDir(), "not-a-directory")
	if err := os.WriteFile(blocked, []byte("synthetic"), 0o600); err != nil {
		t.Fatal(err)
	}
	f.service.cfg.AuthCache = filepath.Join(blocked, "token.json")
	if err := f.service.SignOut(); err == nil || strings.Contains(err.Error(), blocked) {
		t.Fatalf("lease failure was hidden or exposed a path: %v", err)
	}
	if len(f.removed) != 0 {
		t.Fatalf("removed credentials without their leases: %v", f.removed)
	}
	if f.store.Auth().State != control.AuthSignedOut {
		t.Fatal("lease failure left the local account signed in")
	}
}

// TestProfileCarriesTheRenderedAvatar uses an injected fixture rather than any account service.
func TestProfileCarriesTheRenderedAvatar(t *testing.T) {
	calls := 0
	service := New(Config{
		Account: testAccount(), ArtworkDir: t.TempDir(),
		Profile: func(context.Context, *authcache.Account) (catalog.Profile, error) {
			return catalog.Profile{Gamertag: "Steve", XUID: "123"}, nil
		},
		ProfileFeaturedScreenshot: func(context.Context, *authcache.Account, string) (catalog.Image, error) { return catalog.Image{}, nil },
		ProfileAvatar: func(_ context.Context, _ *authcache.Account, xuid, directory string) (catalog.Image, error) {
			calls++
			if xuid != "123" || directory == "" {
				t.Fatal("avatar did not use profile identity/cache")
			}
			return catalog.Image{Path: directory + "/avatar.img"}, nil
		},
	})
	profile, err := service.Profile(context.Background())
	if err != nil || calls != 1 || profile.Avatar.Path == "" || profile.AvatarError {
		t.Fatalf("profile avatar: %+v %v", profile, err)
	}
	service.cfg.ProfileAvatar = func(context.Context, *authcache.Account, string, string) (catalog.Image, error) {
		return catalog.Image{}, errors.New("fixture unavailable")
	}
	profile, err = service.Profile(context.Background())
	if err != nil || !profile.AvatarError || profile.Gamertag != "Steve" {
		t.Fatalf("failed avatar lost available profile: %+v %v", profile, err)
	}
}

type tokenFunc func() (*oauth2.Token, error)

func (f tokenFunc) Token() (*oauth2.Token, error) { return f() }

// A published XUID makes its account a local world's operator, so it must go once the saved sign-in
// is no longer that account's. A shutdown is not such an end.
func TestEndedSignInWithdrawsTheAccountUnlessSignedOut(t *testing.T) {
	const xuid = "2535400000000001"
	for _, test := range []struct {
		name string
		end  func(t *testing.T, path string, reject func())
		want string
	}{
		{"rejected", func(_ *testing.T, _ string, reject func()) { reject() }, control.AuthFailed},
		{"removed", func(t *testing.T, path string, _ func()) { removeSignIn(t, path) }, control.AuthFailed},
		{"replaced", func(t *testing.T, path string, _ func()) {
			removeSignIn(t, path)
			signIn(t, path, func() bool { return false })
		}, control.AuthFailed},
		{"shut down", nil, control.AuthSignedIn},
	} {
		for _, signedOut := range []bool{false, true} {
			t.Run(fmt.Sprintf("%s, signed out %v", test.name, signedOut), func(t *testing.T) {
				path := filepath.Join(t.TempDir(), "token.json")
				rejected := false
				account := authcache.NewAccount(context.Background(), "", signIn(t, path, func() bool { return rejected }), nil)
				t.Cleanup(func() { _ = account.Close() })
				f := newFixture(t, account)
				f.service.cfg.AccountXUID = func(context.Context, *authcache.Account) string { return xuid }
				f.service.PublishSignedIn(context.Background())
				if got := f.store.Auth(); got.XUID != xuid {
					t.Fatalf("auth before the end = %+v", got)
				}
				if test.end == nil {
					_ = account.Close()
				} else {
					test.end(t, path, func() { rejected = true })
					if _, err := account.Token(); err == nil {
						t.Fatal("ended sign-in still served a token")
					}
				}
				want := test.want
				if signedOut {
					if err := f.service.SignOut(); err != nil {
						t.Fatal(err)
					}
					want = control.AuthSignedOut
				}
				f.service.ReportEndedSignIn(context.Background())
				got := f.store.Auth()
				if named := got.XUID != "" || got.Gamertag != ""; got.State != want || named != (want == control.AuthSignedIn) {
					t.Fatalf("auth = %+v, want %s", got, want)
				}
			})
		}
	}
}

// signIn saves a new sign-in at path whose refreshes Microsoft refuses once rejected reports true.
func signIn(t *testing.T, path string, rejected func() bool) oauth2.TokenSource {
	t.Helper()
	source, err := authcache.Source(context.Background(), authcache.Config{
		Path: path,
		Request: func(context.Context, io.Writer) (*oauth2.Token, error) {
			return &oauth2.Token{AccessToken: "x", RefreshToken: "y", Expiry: time.Now().Add(time.Hour)}, nil
		},
		Refresh: func(token *oauth2.Token, _ io.Writer) oauth2.TokenSource {
			return tokenFunc(func() (*oauth2.Token, error) {
				if rejected() {
					return nil, &oauth2.RetrieveError{ErrorCode: "invalid_grant"}
				}
				return token, nil
			})
		},
	})
	if err != nil {
		t.Fatal(err)
	}
	return source
}

func removeSignIn(t *testing.T, path string) {
	t.Helper()
	if err := authcache.Remove(context.Background(), path, os.Remove); err != nil {
		t.Fatal(err)
	}
}

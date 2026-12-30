package launcher

import (
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"os"
	"path/filepath"
	"reflect"
	"sync/atomic"
	"testing"
	"testing/synctest"
	"time"

	"github.com/hashimthearab/rust-mcbe/core/authcache"
	"github.com/hashimthearab/rust-mcbe/core/catalog"
	"github.com/hashimthearab/rust-mcbe/core/internal/testwait"
)

type feedFixture struct {
	dir, art, file string
	featured       func() ([]catalog.FeaturedServer, error)
	calls          int
}

func newFeedFixture(t *testing.T) *feedFixture {
	t.Helper()
	dir := t.TempDir()
	f := &feedFixture{dir: dir, art: filepath.Join(dir, "artwork"), file: filepath.Join(dir, "catalog.json")}
	if err := os.MkdirAll(f.art, 0o700); err != nil {
		t.Fatal(err)
	}
	return f
}

func (f *feedFixture) service() *Service {
	return New(Config{
		Account: testAccount(), ArtworkDir: f.art, CacheFile: f.file,
		Featured: func(context.Context, *authcache.Account) ([]catalog.FeaturedServer, error) {
			f.calls++
			return f.featured()
		},
		Home: func(context.Context, *authcache.Account, *catalog.MessagingSession, string) (catalog.Home, error) {
			return catalog.Home{}, errors.New("offline")
		},
	})
}

// writeCache stores a stale snapshot whose featured logo is image.
func (f *feedFixture) writeCache(t *testing.T, name, image string) {
	t.Helper()
	snap := snapshot{Version: cacheVersion}
	snap.Featured = feed[[]catalog.FeaturedServer]{
		Fetched: time.Now().Add(-time.Hour),
		Value:   []catalog.FeaturedServer{{Name: name, Logo: catalog.Image{URL: "https://a.test/" + image, Path: image}}},
	}
	snap.Home = feed[catalog.Home]{Fetched: time.Now().Add(-time.Hour), Value: catalog.Home{
		RealmInvites: 3,
	}}
	data, _ := json.Marshal(snap)
	if err := os.WriteFile(f.file, data, 0o600); err != nil {
		t.Fatal(err)
	}
}

func (f *feedFixture) cachedFeatured(t *testing.T) string {
	t.Helper()
	var snap snapshot
	data, err := os.ReadFile(f.file)
	if err != nil || json.Unmarshal(data, &snap) != nil || len(snap.Featured.Value) != 1 {
		t.Fatalf("cache file = %s, err = %v", data, err)
	}
	return snap.Featured.Value[0].Name
}

func settle(s *Service) {
	s.mu.Lock()
	flights := s.flights
	s.mu.Unlock()
	for _, f := range flights {
		if f != nil {
			<-f.done
		}
	}
}

// A cold start answers from the cache file while the network fetch is still blocked.
func TestColdStartServesCacheBeforeNetwork(t *testing.T) {
	f := newFeedFixture(t)
	f.writeCache(t, "Cached", "")
	release := make(chan struct{})
	f.featured = func() ([]catalog.FeaturedServer, error) {
		<-release
		return []catalog.FeaturedServer{{Name: "Fresh"}}, nil
	}
	service := f.service()
	servers, err := service.FeaturedServers(context.Background())
	if err != nil || len(servers) != 1 || servers[0].Name != "Cached" {
		t.Fatalf("servers = %+v, err = %v", servers, err)
	}
	if home, err := service.Home(context.Background()); err != nil || home.RealmInvites != 3 {
		t.Fatalf("home = %+v, err = %v", home, err)
	}
	close(release)
	settle(service)
}

// A successful refresh replaces the served copy and rewrites the cache file.
func TestRefreshReplacesSnapshotAndRewritesFile(t *testing.T) {
	f := newFeedFixture(t)
	f.writeCache(t, "Cached", "")
	f.featured = func() ([]catalog.FeaturedServer, error) { return []catalog.FeaturedServer{{Name: "Fresh"}}, nil }
	service := f.service()
	service.Prefetch()
	settle(service)
	servers, err := service.FeaturedServers(context.Background())
	if err != nil || servers[0].Name != "Fresh" || f.cachedFeatured(t) != "Fresh" {
		t.Fatalf("servers = %+v, err = %v", servers, err)
	}
	if home, err := service.Home(context.Background()); err != nil || home.RealmInvites != 3 {
		t.Fatalf("a failed home refresh dropped the cached home: %+v, %v", home, err)
	}
	settle(service)
	if f.calls != 1 {
		t.Fatalf("fresh snapshot refetched: %d calls", f.calls)
	}
}

// A failed refresh keeps both the served copy and the file; with no cache the error surfaces.
func TestFailedRefreshKeepsCache(t *testing.T) {
	f := newFeedFixture(t)
	f.writeCache(t, "Cached", "")
	f.featured = func() ([]catalog.FeaturedServer, error) { return nil, errors.New("offline") }
	service := f.service()
	service.Prefetch()
	settle(service)
	if servers, err := service.FeaturedServers(context.Background()); err != nil || servers[0].Name != "Cached" {
		t.Fatalf("servers = %+v, err = %v", servers, err)
	}
	if f.cachedFeatured(t) != "Cached" {
		t.Fatal("failed refresh rewrote the cache")
	}
	empty := newFeedFixture(t)
	empty.featured = f.featured
	if _, err := empty.service().FeaturedServers(context.Background()); err == nil {
		t.Fatal("uncached failure returned no error")
	}
}

// A partial result replaces the cached list in memory and on disk even when it is empty, so an
// experience the services now hide does not linger.
func TestPartialFeaturedListReplacesTheCache(t *testing.T) {
	for name, partial := range map[string][]catalog.FeaturedServer{"rows": {{Name: "Partial"}}, "empty": {}} {
		t.Run(name, func(t *testing.T) {
			f := newFeedFixture(t)
			f.writeCache(t, "Hidden", "")
			f.featured = func() ([]catalog.FeaturedServer, error) {
				return partial, fmt.Errorf("%w: one source offline", catalog.ErrServersPartial)
			}
			service := f.service()
			service.Prefetch()
			settle(service)
			servers, err := service.FeaturedServers(context.Background())
			if err != nil || !reflect.DeepEqual(servers, partial) {
				t.Fatalf("servers = %+v, err = %v, want %+v", servers, err, partial)
			}
			restarted := f.service()
			if got := restarted.snap.Featured.Value; !reflect.DeepEqual(got, partial) {
				t.Fatalf("cache file holds %+v, want %+v", got, partial)
			}
		})
	}
}

// Pruning removes only unreferenced old persona art; the client's cache files and recent or
// referenced persona art stay.
func TestPruneRemovesOnlyUnreferencedPersonaArt(t *testing.T) {
	f := newFeedFixture(t)
	path := func(name string) string { return filepath.Join(f.art, name) }
	old := time.Now().Add(-time.Hour)
	names := []string{"persona-head.img", "persona-avatar-a.img", "persona-avatar-stale.img", "persona-avatar-young.img", "0123abcd.img", "notes.txt"}
	for _, name := range names {
		if err := os.WriteFile(path(name), []byte("x"), 0o600); err != nil {
			t.Fatal(err)
		}
		if name != "persona-avatar-young.img" {
			_ = os.Chtimes(path(name), old, old)
		}
	}
	f.featured = func() ([]catalog.FeaturedServer, error) { return []catalog.FeaturedServer{{Name: "S"}}, nil }
	service := f.service()
	service.snap.Home.Value.PersonaHead = catalog.Image{Path: path("persona-head.img")}
	service.profileArt = path("persona-avatar-a.img")
	if _, err := service.FeaturedServers(context.Background()); err != nil {
		t.Fatal(err)
	}
	settle(service)
	for name, want := range map[string]bool{
		"persona-head.img": true, "persona-avatar-a.img": true, "persona-avatar-stale.img": false,
		"persona-avatar-young.img": true, "0123abcd.img": true, "notes.txt": true,
	} {
		if _, err := os.Stat(path(name)); (err == nil) != want {
			t.Fatalf("%s exists = %v, want %v", name, err == nil, want)
		}
	}
}

// A cached image whose file vanished loads without a path so the client never gets a dead one.
func TestLoadDropsMissingImagePaths(t *testing.T) {
	f := newFeedFixture(t)
	f.writeCache(t, "Cached", filepath.Join(f.art, "gone.img"))
	f.featured = func() ([]catalog.FeaturedServer, error) { return nil, errors.New("offline") }
	service := f.service()
	servers, _ := service.FeaturedServers(context.Background())
	settle(service)
	if servers[0].Logo.Path != "" || servers[0].Logo.URL == "" {
		t.Fatalf("logo = %+v", servers[0].Logo)
	}
}

// A cache from another version is dropped even while fresh, and the next fetch replaces it.
func TestOtherCacheVersionIsRefetched(t *testing.T) {
	f := newFeedFixture(t)
	data, err := json.Marshal(snapshot{
		Version:  cacheVersion - 1,
		Featured: feed[[]catalog.FeaturedServer]{Fetched: time.Now(), Value: []catalog.FeaturedServer{{Name: "Old"}}},
	})
	if err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(f.file, data, 0o600); err != nil {
		t.Fatal(err)
	}
	f.featured = func() ([]catalog.FeaturedServer, error) { return []catalog.FeaturedServer{{Name: "Fresh"}}, nil }
	service := f.service()
	servers, err := service.FeaturedServers(context.Background())
	settle(service)
	if err != nil || len(servers) != 1 || servers[0].Name != "Fresh" {
		t.Fatalf("servers = %+v, err = %v", servers, err)
	}
	if cached := f.cachedFeatured(t); cached != "Fresh" {
		t.Fatalf("cached server = %q", cached)
	}
}

// Cached data stays available even when a refresh stalls beyond the requester's lifetime.
func TestCachedFeaturedSurvivesStalledRefresh(t *testing.T) {
	synctest.Test(t, func(t *testing.T) {
		f := newFeedFixture(t)
		f.writeCache(t, "Cached", "")
		release := make(chan struct{})
		f.featured = func() ([]catalog.FeaturedServer, error) { <-release; return nil, errors.New("offline") }
		service := f.service()
		service.Prefetch()
		synctest.Wait()
		ctx, cancel := context.WithCancel(context.Background())
		cancel()
		servers, err := service.FeaturedServers(ctx)
		close(release)
		settle(service)
		if err != nil || len(servers) != 1 || servers[0].Name != "Cached" {
			t.Fatalf("servers = %+v, err = %v", servers, err)
		}
		if f.cachedFeatured(t) != "Cached" {
			t.Fatal("failed refresh lost persisted data")
		}
	})
}

// A stalled cold fetch finishes before the caller's longer deadline expires.
func TestStalledFeaturedFetchIsBounded(t *testing.T) {
	synctest.Test(t, func(t *testing.T) {
		service := New(Config{Account: testAccount(), Featured: func(ctx context.Context, _ *authcache.Account) ([]catalog.FeaturedServer, error) {
			<-ctx.Done()
			return nil, ctx.Err()
		}})
		ctx, cancel := context.WithTimeout(context.Background(), time.Minute)
		defer cancel()
		_, err := service.FeaturedServers(ctx)
		settle(service)
		if !errors.Is(err, context.DeadlineExceeded) || ctx.Err() != nil {
			t.Fatalf("fetch err = %v, caller err = %v", err, ctx.Err())
		}
	})
}

func TestAccountSwitchDiscardsPreviousAccountsCatalogCache(t *testing.T) {
	f := newFeedFixture(t)
	firstSnap := snapshot{
		Version:  cacheVersion,
		Account:  "account-1",
		Featured: feed[[]catalog.FeaturedServer]{Fetched: time.Now(), Value: []catalog.FeaturedServer{{Name: "FirstFeatured"}}},
		Home:     feed[catalog.Home]{Fetched: time.Now(), Value: catalog.Home{RealmInvites: 9}},
	}
	data, err := json.Marshal(firstSnap)
	if err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(f.file, data, 0o600); err != nil {
		t.Fatal(err)
	}

	service := New(Config{
		Account:     testAccount(),
		ArtworkDir:  f.art,
		CacheFile:   f.file,
		AccountXUID: func(context.Context, *authcache.Account) string { return "account-2" },
		Featured: func(context.Context, *authcache.Account) ([]catalog.FeaturedServer, error) {
			return []catalog.FeaturedServer{{Name: "SecondFeatured"}}, nil
		},
		Home: func(context.Context, *authcache.Account, *catalog.MessagingSession, string) (catalog.Home, error) {
			return catalog.Home{RealmInvites: 1}, nil
		},
	})
	servers, err := service.FeaturedServers(context.Background())
	if err != nil || len(servers) != 1 || servers[0].Name != "SecondFeatured" {
		t.Fatalf("servers = %+v, err = %v; want fresh feed for second account", servers, err)
	}
	home, err := service.Home(context.Background())
	if err != nil || home.RealmInvites != 1 {
		t.Fatalf("home = %+v, err = %v; want fresh home for second account", home, err)
	}
	settle(service)

	raw, err := os.ReadFile(f.file)
	if err != nil {
		t.Fatal(err)
	}
	var saved snapshot
	if err := json.Unmarshal(raw, &saved); err != nil || saved.Account != "account-2" {
		t.Fatalf("saved account = %q, err = %v", saved.Account, err)
	}
}

// A failed XUID lookup keeps the owned cache instead of treating it as another account's.
func TestFailedAccountLookupKeepsCachedFeeds(t *testing.T) {
	f := newFeedFixture(t)
	f.writeCache(t, "Cached", "")
	var snap snapshot
	data, _ := os.ReadFile(f.file)
	_ = json.Unmarshal(data, &snap)
	snap.Account = "account-1"
	data, _ = json.Marshal(snap)
	if err := os.WriteFile(f.file, data, 0o600); err != nil {
		t.Fatal(err)
	}
	var xuid atomic.Value
	xuid.Store("account-1")
	service := New(Config{
		Account: testAccount(), ArtworkDir: f.art, CacheFile: f.file,
		AccountXUID: func(context.Context, *authcache.Account) string { return xuid.Load().(string) },
		Featured: func(context.Context, *authcache.Account) ([]catalog.FeaturedServer, error) {
			return nil, errors.New("offline")
		},
		Home: func(context.Context, *authcache.Account, *catalog.MessagingSession, string) (catalog.Home, error) {
			return catalog.Home{}, errors.New("offline")
		},
	})
	xuid.Store("")
	servers, err := service.FeaturedServers(context.Background())
	settle(service)
	if err != nil || len(servers) != 1 || servers[0].Name != "Cached" {
		t.Fatalf("servers = %+v, err = %v; want the cached feed", servers, err)
	}
	if home, err := service.Home(context.Background()); err != nil || home.RealmInvites != 3 {
		t.Fatalf("home = %+v, err = %v; want the cached home", home, err)
	}
}

// claimDuringHomeRefresh starts a Home refresh while the XUID is unknown, lets a Featured read
// claim the snapshot for account-1 while it runs, and returns the finished flight.
func claimDuringHomeRefresh(t *testing.T, service *Service, xuid *atomic.Value, homeStarted, releaseHome chan struct{}) *flight {
	t.Helper()
	src, err := service.source()
	if err != nil {
		t.Fatal(err)
	}
	home := refresh(service, src, homeFeed)
	<-homeStarted
	xuid.Store("account-1")
	if servers, err := service.FeaturedServers(context.Background()); err != nil || len(servers) != 1 {
		t.Fatalf("servers = %+v, err = %v", servers, err)
	}
	close(releaseHome)
	<-home.done
	return home
}

func newClaimService(f *feedFixture, xuid *atomic.Value, homeStarted, releaseHome chan struct{}) *Service {
	return New(Config{
		Account: testAccount(), ArtworkDir: f.art, CacheFile: f.file,
		AccountXUID: func(context.Context, *authcache.Account) string { return xuid.Load().(string) },
		Featured: func(context.Context, *authcache.Account) ([]catalog.FeaturedServer, error) {
			return []catalog.FeaturedServer{{Name: "Owned"}}, nil
		},
		Home: func(context.Context, *authcache.Account, *catalog.MessagingSession, string) (catalog.Home, error) {
			close(homeStarted)
			<-releaseHome
			return catalog.Home{RealmInvites: 7}, nil
		},
	})
}

// The service's one account fetched a refresh that began before its XUID was known, so the
// result fills the snapshot once that account claims it.
func TestRefreshStartedWithoutAccountKeepsResultAfterAccountClaim(t *testing.T) {
	f := newFeedFixture(t)
	var xuid atomic.Value
	xuid.Store("")
	homeStarted, releaseHome := make(chan struct{}), make(chan struct{})
	service := newClaimService(f, &xuid, homeStarted, releaseHome)
	home := claimDuringHomeRefresh(t, service, &xuid, homeStarted, releaseHome)
	if home.err != nil {
		t.Fatalf("home refresh err = %v, want success", home.err)
	}
	service.mu.Lock()
	defer service.mu.Unlock()
	if service.snap.Account != "account-1" || service.snap.Home.Value.RealmInvites != 7 {
		t.Fatalf("snapshot = %+v; want account-1 with the fetched home", service.snap)
	}
}

// A fresh refresh that began over an unowned cached snapshot fills the claiming account's snapshot.
func TestRefreshStartedOverUnownedCacheKeepsFreshResultAfterAccountClaim(t *testing.T) {
	f := newFeedFixture(t)
	f.writeCache(t, "Unowned", "")
	var xuid atomic.Value
	xuid.Store("")
	homeStarted, releaseHome := make(chan struct{}), make(chan struct{})
	service := newClaimService(f, &xuid, homeStarted, releaseHome)
	home := claimDuringHomeRefresh(t, service, &xuid, homeStarted, releaseHome)
	if home.err != nil {
		t.Fatalf("home refresh err = %v, want success", home.err)
	}
	service.mu.Lock()
	defer service.mu.Unlock()
	if service.snap.Account != "account-1" || service.snap.Home.Value.RealmInvites != 7 {
		t.Fatalf("snapshot = %+v; want account-1 with the fetched home", service.snap)
	}
}

// A waiting Home read fetches again when the account claims the snapshot after its refresh
// committed but before the read saw the result, instead of answering with an empty Home.
func TestWaitingReadRefetchesWhenAccountClaimClearsCommittedResult(t *testing.T) {
	f := newFeedFixture(t)
	var xuid atomic.Value
	xuid.Store("")
	releaseHome := make(chan struct{})
	service := New(Config{
		Account: testAccount(), ArtworkDir: f.art, CacheFile: f.file,
		AccountXUID: func(context.Context, *authcache.Account) string { return xuid.Load().(string) },
		Home: func(context.Context, *authcache.Account, *catalog.MessagingSession, string) (catalog.Home, error) {
			<-releaseHome
			return catalog.Home{RealmInvites: 7}, nil
		},
	})
	src, err := service.source()
	if err != nil {
		t.Fatal(err)
	}
	type result struct {
		home catalog.Home
		err  error
	}
	read := make(chan result, 1)
	service.disk.Lock()
	go func() {
		home, err := service.Home(context.Background())
		read <- result{home, err}
	}()
	close(releaseHome)
	testwait.Eventually(t, testwait.DefaultTimeout, "the home refresh to commit", func() bool {
		service.mu.Lock()
		defer service.mu.Unlock()
		return !service.snap.Home.Fetched.IsZero()
	})
	xuid.Store("account-1")
	service.syncAccount(context.Background(), src)
	service.disk.Unlock()
	got := <-read
	if got.err != nil || got.home.RealmInvites != 7 {
		t.Fatalf("home = %+v, err = %v; want the refetched home", got.home, got.err)
	}
}

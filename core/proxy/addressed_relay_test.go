package proxy

import (
	"context"
	"errors"
	"fmt"
	"log/slog"
	"math"
	"reflect"
	"strconv"
	"sync/atomic"
	"testing"
	"testing/synctest"
	"time"

	"github.com/df-mc/go-nethernet"
	"github.com/hashimthearab/rust-mcbe/core/authcache"
	"github.com/hashimthearab/rust-mcbe/core/internal/streamnet"
	"github.com/hashimthearab/rust-mcbe/core/internal/testwait"
	"github.com/sandertv/gophertunnel/minecraft"
	"golang.org/x/oauth2"
)

// testRelay counts the signaling connections, relay config requests and connection closes of one
// account, on a clock the test controls. answer answers each request. Its methods are those of one
// join; shared reaches the account's relay for other joins, and signOut ends the account.
type testRelay struct {
	*joinRelay
	shared   *xboxRelay
	signOut  context.CancelFunc
	answer   func(context.Context) (*nethernet.Credentials, error)
	dials    atomic.Int32
	requests atomic.Int32
	closes   atomic.Int32
	clock    time.Time
}

func newTestRelay(answer func(context.Context) (*nethernet.Credentials, error)) *testRelay {
	account, signOut := context.WithCancel(context.Background())
	relay := &testRelay{signOut: signOut, answer: answer, clock: time.Unix(1_000_000, 0)}
	relay.shared = newXboxRelay(account, relay.dial, slog.New(slog.DiscardHandler))
	relay.shared.now = func() time.Time { return relay.clock }
	relay.joinRelay = relay.shared.join()
	return relay
}

func (r *testRelay) dial(context.Context) (relaySignaling, error) {
	r.dials.Add(1)
	return testRelaySignaling{r}, nil
}

// want fails t unless every signaling connection made so far carried one request and was closed,
// and there were count of them. It needs a synctest bubble to let the closes finish.
func (r *testRelay) want(t *testing.T, count int32) {
	t.Helper()
	synctest.Wait()
	if dials, requests, closes := r.dials.Load(), r.requests.Load(), r.closes.Load(); dials != count || requests != count || closes != count {
		t.Fatalf("signaling dials = %d, requests = %d, closes = %d; want %d of each", dials, requests, closes, count)
	}
}

// testRelaySignaling is one of its relay's signaling connections.
type testRelaySignaling struct{ relay *testRelay }

func (s testRelaySignaling) AwaitCredentials(ctx context.Context) (*nethernet.Credentials, error) {
	s.relay.requests.Add(1)
	return s.relay.answer(ctx)
}

func (s testRelaySignaling) Close() error {
	s.relay.closes.Add(1)
	return nil
}

// wantSTUN and wantLocal check what one connection gathers with, from any goroutine.
func wantSTUN(t *testing.T, join *joinRelay) {
	t.Helper()
	if credentials, err := join.Credentials(t.Context()); err != nil || !reflect.DeepEqual(credentials, gatheringConfig()) {
		t.Errorf("gathering config = %+v, %v; want the relay config's STUN URL", credentials, err)
	}
}

func wantLocal(t *testing.T, join *joinRelay) {
	t.Helper()
	if credentials, err := join.Credentials(t.Context()); err != nil || credentials != nil {
		t.Errorf("gathering config = %+v, %v; want local candidates only", credentials, err)
	}
}

// relayConfig is a signaling service answer shaped like the live one: one server listing a STUN
// and a TURN URL with TURN credentials, plus a TURN-only server.
func relayConfig() *nethernet.Credentials {
	return &nethernet.Credentials{ExpirationInSeconds: 60, ICEServers: []nethernet.ICEServer{
		{Username: "user", Password: "pass", URLs: []string{"stun:relay.example:3478", "turn:relay.example:3478"}},
		{Username: "user", Password: "pass", URLs: []string{"turns:relay.example:443"}},
	}}
}

// gatheringConfig is relayConfig as a connection gathers with it: its STUN URL alone.
func gatheringConfig() *nethernet.Credentials {
	return &nethernet.Credentials{ExpirationInSeconds: 60, ICEServers: []nethernet.ICEServer{
		{URLs: []string{"stun:relay.example:3478"}},
	}}
}

// A signed-in addressed NetherNet join gathers through the account's relay config, requested
// once and copied per connection.
func TestSignedInAddressedJoinGathersWithAccountRelay(t *testing.T) {
	relay := newTestRelay(func(context.Context) (*nethernet.Credentials, error) { return relayConfig(), nil })
	gather := remoteServerNetwork(slog.New(slog.DiscardHandler), nil, relay.joinRelay).NetherNet.Dialer.Credentials
	if gather == nil {
		t.Fatal("signed-in addressed joins gather local candidates only")
	}
	first, err := gather(t.Context())
	if err != nil || !reflect.DeepEqual(first, gatheringConfig()) {
		t.Fatalf("gathering config = %+v, %v; want the account relay config's STUN URL", first, err)
	}
	first.ICEServers[0].URLs[0] = "stun:changed.invalid:3478"
	second, err := gather(t.Context())
	if err != nil || !reflect.DeepEqual(second, gatheringConfig()) {
		t.Fatal("one connection changed another connection's relay config")
	}
	if got := relay.requests.Load(); got != 1 {
		t.Fatalf("relay config requested %d times, want 1", got)
	}
}

// Signed-out joins have no account relay config and gather local candidates only.
func TestSignedOutAddressedJoinGathersLocally(t *testing.T) {
	if remoteServerNetwork(slog.New(slog.DiscardHandler), nil, nil).NetherNet.Dialer.Credentials != nil {
		t.Fatal("signed-out addressed joins request a relay config")
	}
}

// A refused relay config request leaves the join gathering local candidates, and the next
// connection asks again.
func TestUnavailableRelayConfigGathersLocally(t *testing.T) {
	relay := newTestRelay(func(context.Context) (*nethernet.Credentials, error) {
		return nil, errors.New("signaling unavailable")
	})
	for range 2 {
		credentials, err := relay.Credentials(t.Context())
		if err != nil || credentials != nil {
			t.Fatalf("gathering config = %+v, %v; want local candidates only", credentials, err)
		}
	}
	if got := relay.requests.Load(); got != 2 {
		t.Fatalf("relay config requested %d times, want 2", got)
	}
}

// A join that prefetched a failed relay config gathers locally without requesting it again; the
// next connection asks again.
func TestFailedRelayPrefetchServesItsJoin(t *testing.T) {
	relay := newTestRelay(func(context.Context) (*nethernet.Credentials, error) {
		return nil, errors.New("signaling unavailable")
	})
	<-relay.start().done
	for want := int32(1); want <= 2; want++ {
		if credentials, err := relay.Credentials(t.Context()); err != nil || credentials != nil {
			t.Fatalf("gathering config = %+v, %v; want local candidates only", credentials, err)
		}
		if got := relay.requests.Load(); got != want {
			t.Fatalf("relay config requested %d times, want %d", got, want)
		}
	}
}

// A request that ignores its deadline still releases the join to local candidates at the bound.
func TestStalledRelayRequestReleasesJoinAtItsBound(t *testing.T) {
	synctest.Test(t, func(t *testing.T) {
		release := make(chan struct{})
		relay := newTestRelay(func(context.Context) (*nethernet.Credentials, error) {
			<-release
			return relayConfig(), nil
		})
		started := time.Now()
		credentials, err := relay.Credentials(t.Context())
		waited := time.Since(started)
		close(release)
		if err != nil || credentials != nil {
			t.Fatalf("gathering config = %+v, %v; want local candidates only", credentials, err)
		}
		if waited != relayFetchTimeout {
			t.Fatalf("join waited %s, want %s", waited, relayFetchTimeout)
		}
		synctest.Wait()
	})
}

// A relay config is reused until the signaling service's expiry, then requested again.
func TestExpiredRelayConfigIsRequestedAgain(t *testing.T) {
	relay := newTestRelay(func(context.Context) (*nethernet.Credentials, error) { return relayConfig(), nil })
	for _, advance := range []time.Duration{0, 59 * time.Second, 2 * time.Second} {
		relay.clock = relay.clock.Add(advance)
		if _, err := relay.Credentials(t.Context()); err != nil {
			t.Fatal(err)
		}
	}
	if got := relay.requests.Load(); got != 2 {
		t.Fatalf("relay config requested %d times, want 2", got)
	}
}

// A transfer to another addressed server keeps the target's relay config.
func TestAddressedTransferKeepsTargetRelay(t *testing.T) {
	relay := newTestRelay(func(context.Context) (*nethernet.Credentials, error) { return relayConfig(), nil })
	target := &resolvedUpstreamTarget{address: "first.example:19132", relay: relay.joinRelay}
	if _, err := relay.Credentials(t.Context()); err != nil {
		t.Fatal(err)
	}
	transfer, ok := networkForAddress(target, "second.example:19132", nil).(addressedServerNetwork)
	if !ok || transfer.NetherNet.Dialer.Credentials == nil {
		t.Fatal("transfer lost the signed-in relay config")
	}
	if credentials, err := transfer.NetherNet.Dialer.Credentials(t.Context()); err != nil || !reflect.DeepEqual(credentials, gatheringConfig()) {
		t.Fatalf("transfer gathering config = %+v, %v", credentials, err)
	}
	if got := relay.requests.Load(); got != 1 {
		t.Fatalf("relay config requested %d times, want 1", got)
	}
}

// A join that gives up stops waiting, while the request it started still completes for the
// next connection.
func TestRelayRequestOutlivesCancelledWait(t *testing.T) {
	release := make(chan struct{})
	relay := newTestRelay(func(context.Context) (*nethernet.Credentials, error) {
		<-release
		return relayConfig(), nil
	})
	cancelled, cancel := context.WithCancel(t.Context())
	cancel()
	if _, err := relay.Credentials(cancelled); !errors.Is(err, context.Canceled) {
		t.Fatalf("cancelled wait = %v, want context.Canceled", err)
	}
	close(release)
	if credentials, err := relay.Credentials(t.Context()); err != nil || !reflect.DeepEqual(credentials, gatheringConfig()) {
		t.Fatalf("gathering config = %+v, %v", credentials, err)
	}
	if got := relay.requests.Load(); got != 1 {
		t.Fatalf("relay config requested %d times, want 1", got)
	}
}

// Selecting NetherNet starts the relay config request, which the HTTP join then reuses.
func TestAddressedHTTPJoinPrefetchesRelayConfig(t *testing.T) {
	address := trustedListenerAddress(t)
	relay := newTestRelay(func(context.Context) (*nethernet.Credentials, error) {
		return &nethernet.Credentials{ExpirationInSeconds: 60}, nil
	})
	ctx, cancel := context.WithTimeout(t.Context(), 15*time.Second)
	defer cancel()
	connection, err := remoteServerNetwork(slog.New(slog.DiscardHandler), nil, relay.joinRelay).DialContext(ctx, address)
	if err != nil {
		t.Fatal(err)
	}
	_ = connection.Close()
	if got := relay.requests.Load(); got != 1 {
		t.Fatalf("relay config requested %d times, want 1", got)
	}
}

// Connections gather through the relay config's STUN URL only. Its TURN server cannot allocate for
// pion, so a TURN URL only delayed the offer by about 8 s, and it would relay the join through
// Microsoft's servers, which servers' VPN checks flag.
func TestRelayGathersWithoutTURN(t *testing.T) {
	relay := newTestRelay(func(context.Context) (*nethernet.Credentials, error) { return relayConfig(), nil })
	credentials, err := relay.Credentials(t.Context())
	if err != nil || !reflect.DeepEqual(credentials, gatheringConfig()) {
		t.Fatalf("gathering config = %+v, %v; want STUN only", credentials, err)
	}
	turnOnly := newTestRelay(func(context.Context) (*nethernet.Credentials, error) {
		return &nethernet.Credentials{ExpirationInSeconds: 60, ICEServers: relayConfig().ICEServers[1:]}, nil
	})
	if credentials, err := turnOnly.Credentials(t.Context()); err != nil || len(credentials.ICEServers) != 0 {
		t.Fatalf("TURN-only gathering config = %+v, %v; want no ICE servers", credentials, err)
	}
}

// Realm, friend and raw NetherNet joins gather through the STUN URLs of the signaling service's
// ICE servers only, as addressed joins do.
func TestSignaledJoinGathersWithoutTURN(t *testing.T) {
	signaling := stunOnlySignaling{credentialsSignaling{credentials: relayConfig()}}
	credentials, err := signaling.Credentials(t.Context())
	if err != nil || !reflect.DeepEqual(credentials, gatheringConfig()) {
		t.Fatalf("gathering config = %+v, %v; want STUN only", credentials, err)
	}
	none, err := stunOnlySignaling{credentialsSignaling{}}.Credentials(t.Context())
	if err != nil || none != nil {
		t.Fatalf("gathering config without ICE servers = %+v, %v; want nil", none, err)
	}
}

// A fresh signaling connection answers Credentials with no servers until its first TURN answer
// arrives, so a dial waits through AwaitCredentials before gathering. The STUN-only wrapper must
// keep that wait visible, or the dial gathers host candidates only and a friend behind NAT is
// unreachable.
func TestSignaledJoinWaitsForCredentials(t *testing.T) {
	signaling := stunOnlySignaling{awaitingSignaling{credentials: relayConfig()}}
	awaiter, ok := any(signaling).(nethernet.CredentialsAwaiter)
	if !ok {
		t.Fatal("STUN-only signaling hides the credentials wait, so a fresh dial gathers without ICE servers")
	}
	credentials, err := awaiter.AwaitCredentials(t.Context())
	if err != nil || !reflect.DeepEqual(credentials, gatheringConfig()) {
		t.Fatalf("awaited gathering config = %+v, %v; want STUN only", credentials, err)
	}
}

// awaitingSignaling is signaling whose Credentials answer is still in flight: Credentials reports
// no servers yet, and only AwaitCredentials returns them.
type awaitingSignaling struct {
	minecraft.SignalingConn
	credentials *nethernet.Credentials
}

func (awaitingSignaling) Credentials(context.Context) (*nethernet.Credentials, error) {
	return &nethernet.Credentials{}, nil
}

func (s awaitingSignaling) AwaitCredentials(context.Context) (*nethernet.Credentials, error) {
	return s.credentials, nil
}

// credentialsSignaling is signaling that only answers Credentials.
type credentialsSignaling struct {
	minecraft.SignalingConn
	credentials *nethernet.Credentials
}

func (s credentialsSignaling) Credentials(context.Context) (*nethernet.Credentials, error) {
	return s.credentials, nil
}

// A join that prefetched a failed relay config and never asked for it leaves no failure behind:
// the next join requests again. A config that arrived is shared with the next join.
func TestRelayFailureStaysWithItsJoin(t *testing.T) {
	failing := true
	relay := newTestRelay(func(context.Context) (*nethernet.Credentials, error) {
		if failing {
			return nil, errors.New("signaling unavailable")
		}
		return relayConfig(), nil
	})
	<-relay.start().done
	failing = false
	next := relay.shared.join()
	if credentials, err := next.Credentials(t.Context()); err != nil || !reflect.DeepEqual(credentials, gatheringConfig()) {
		t.Fatalf("next join gathering config = %+v, %v; want a fresh request's STUN URL", credentials, err)
	}
	if credentials, err := relay.shared.join().Credentials(t.Context()); err != nil || !reflect.DeepEqual(credentials, gatheringConfig()) {
		t.Fatalf("third join gathering config = %+v, %v", credentials, err)
	}
	if got := relay.requests.Load(); got != 2 {
		t.Fatalf("relay config requested %d times, want 2", got)
	}
}

// A join that starts during the warmup shares its one request, and the config then serves later
// joins and transfers.
func TestJoinSharesRelayWarmup(t *testing.T) {
	synctest.Test(t, func(t *testing.T) {
		release := make(chan struct{})
		relay := newTestRelay(func(context.Context) (*nethernet.Credentials, error) {
			<-release
			return relayConfig(), nil
		})
		defer relay.shared.Close()
		relay.shared.start()
		relay.start()
		joined := make(chan struct{})
		go func() {
			defer close(joined)
			wantSTUN(t, relay.joinRelay)
		}()
		synctest.Wait()
		select {
		case <-joined:
			t.Fatal("the join did not wait for the running warmup")
		default:
		}
		close(release)
		<-joined

		later := relay.shared.join()
		later.start()
		wantSTUN(t, later)
		target := &resolvedUpstreamTarget{address: "first.example:19132", relay: later}
		transfer := networkForAddress(target, "second.example:19132", nil).(addressedServerNetwork)
		if credentials, err := transfer.NetherNet.Dialer.Credentials(t.Context()); err != nil || !reflect.DeepEqual(credentials, gatheringConfig()) {
			t.Fatalf("transfer gathering config = %+v, %v", credentials, err)
		}
		relay.want(t, 1)
	})
}

// A failed warmup is never retried on its own nor remembered: the next join asks afresh.
func TestFailedRelayWarmupIsRequestedAgainByJoin(t *testing.T) {
	synctest.Test(t, func(t *testing.T) {
		failing := true
		relay := newTestRelay(func(context.Context) (*nethernet.Credentials, error) {
			if failing {
				return nil, errors.New("signaling unavailable")
			}
			return relayConfig(), nil
		})
		defer relay.shared.Close()
		relay.shared.start()
		<-time.After(24 * time.Hour)
		relay.want(t, 1)
		failing = false
		relay.start()
		wantSTUN(t, relay.joinRelay)
		relay.want(t, 2)
	})
}

// A warmup that fails under a waiting join leaves that join on local candidates; a later one retries.
func TestRelayWarmupFailureReleasesWaitingJoin(t *testing.T) {
	synctest.Test(t, func(t *testing.T) {
		answers := make(chan *nethernet.Credentials)
		relay := newTestRelay(func(context.Context) (*nethernet.Credentials, error) {
			if credentials := <-answers; credentials != nil {
				return credentials, nil
			}
			return nil, errors.New("signaling unavailable")
		})
		defer relay.shared.Close()
		relay.shared.start()
		relay.start()
		go func() { answers <- nil }()
		wantLocal(t, relay.joinRelay)
		relay.want(t, 1)
		go func() { answers <- relayConfig() }()
		wantSTUN(t, relay.shared.join())
		relay.want(t, 2)
	})
}

// Cancelling a join frees only that join; the warmup it waited for still serves the next one.
func TestCancelledJoinLeavesRelayWarmupRunning(t *testing.T) {
	synctest.Test(t, func(t *testing.T) {
		release := make(chan struct{})
		relay := newTestRelay(func(ctx context.Context) (*nethernet.Credentials, error) {
			select {
			case <-release:
				return relayConfig(), nil
			case <-ctx.Done():
				return nil, ctx.Err()
			}
		})
		defer relay.shared.Close()
		relay.shared.start()
		relay.start()
		ctx, cancel := context.WithCancel(t.Context())
		waited := make(chan error, 1)
		go func() {
			_, err := relay.Credentials(ctx)
			waited <- err
		}()
		synctest.Wait()
		started := time.Now()
		cancel()
		if err := <-waited; !errors.Is(err, context.Canceled) || time.Since(started) != 0 {
			t.Fatalf("cancelled join returned %v after %s, want context.Canceled at once", err, time.Since(started))
		}
		close(release)
		wantSTUN(t, relay.shared.join())
		relay.want(t, 1)
	})
}

// Sign-out and shutdown cancel a running request, release its waiting join to local candidates and
// close its signaling. An answer that arrives anyway is ignored, and nothing is requested again.
func TestAccountEndStopsRelayRequest(t *testing.T) {
	for _, end := range []struct {
		name string
		stop func(*testRelay)
	}{
		{"sign-out", func(relay *testRelay) { relay.signOut() }},
		{"shutdown", func(relay *testRelay) { relay.shared.Close() }},
	} {
		for _, late := range []bool{false, true} {
			t.Run(fmt.Sprintf("%s/late answer %t", end.name, late), func(t *testing.T) {
				synctest.Test(t, func(t *testing.T) {
					relay := newTestRelay(func(ctx context.Context) (*nethernet.Credentials, error) {
						<-ctx.Done()
						if late {
							return relayConfig(), nil
						}
						return nil, ctx.Err()
					})
					defer relay.shared.Close()
					relay.shared.start()
					relay.start()
					joined := make(chan struct{})
					go func() {
						defer close(joined)
						wantLocal(t, relay.joinRelay)
					}()
					synctest.Wait()
					started := time.Now()
					end.stop(relay)
					<-joined
					relay.want(t, 1)
					if waited := time.Since(started); waited != 0 {
						t.Fatalf("the request ended %s after the account", waited)
					}
					wantLocal(t, relay.shared.join())
					relay.want(t, 1)
				})
			})
		}
	}
}

// A config fetched before sign-out reaches no later connection, not even one that prefetched it,
// while the account signed in next requests its own.
func TestReplacedAccountRelayConfigIsDropped(t *testing.T) {
	synctest.Test(t, func(t *testing.T) {
		answer := func(context.Context) (*nethernet.Credentials, error) { return relayConfig(), nil }
		previous, next := newTestRelay(answer), newTestRelay(answer)
		defer previous.shared.Close()
		defer next.shared.Close()
		<-previous.start().done
		previous.signOut()
		wantLocal(t, previous.joinRelay)
		wantLocal(t, previous.shared.join())
		previous.want(t, 1)
		if previous.shared.latest != nil {
			t.Fatal("sign-out kept the relay config in memory")
		}
		wantSTUN(t, next.joinRelay)
		next.want(t, 1)
	})
}

// Close waits for signaling to close, but never past its bound.
func TestRelayCloseWaitsForSignaling(t *testing.T) {
	for _, test := range []struct{ closing, want time.Duration }{
		{relayCloseTimeout / 2, relayCloseTimeout / 2},
		{relayCloseTimeout * 5, relayCloseTimeout},
	} {
		synctest.Test(t, func(t *testing.T) {
			relay := newXboxRelay(t.Context(), func(context.Context) (relaySignaling, error) {
				return slowClosingSignaling{after: test.closing}, nil
			}, slog.New(slog.DiscardHandler))
			<-relay.start().done
			started := time.Now()
			relay.Close()
			if waited := time.Since(started); waited != test.want {
				t.Fatalf("Close took %s for signaling that closes in %s, want %s", waited, test.closing, test.want)
			}
			relay.workers.Wait() // a slower close still ends
		})
	}
}

// slowClosingSignaling answers at once and takes a while to close.
type slowClosingSignaling struct{ after time.Duration }

func (slowClosingSignaling) AwaitCredentials(context.Context) (*nethernet.Credentials, error) {
	return relayConfig(), nil
}

func (s slowClosingSignaling) Close() error {
	<-time.After(s.after)
	return nil
}

// A config that expires while its join authenticates is requested once more, for every join that
// holds the expired one, instead of reaching candidate gathering.
func TestRelayConfigExpiringDuringAuthenticationIsRefreshed(t *testing.T) {
	synctest.Test(t, func(t *testing.T) {
		stale := true
		relay := newTestRelay(func(context.Context) (*nethernet.Credentials, error) {
			if stale {
				return &nethernet.Credentials{ExpirationInSeconds: 60, ICEServers: []nethernet.ICEServer{
					{URLs: []string{"stun:expired.example:3478"}},
				}}, nil
			}
			return relayConfig(), nil
		})
		defer relay.shared.Close()
		other := relay.shared.join()
		<-relay.start().done
		<-other.start().done
		stale = false
		relay.clock = relay.clock.Add(time.Minute)
		wantSTUN(t, relay.joinRelay)
		wantSTUN(t, other)
		relay.want(t, 2)
	})
}

// A config without a usable lifetime is refused rather than kept or wrapped into the past.
func TestRelayConfigWithUnusableLifetimeIsRefused(t *testing.T) {
	unusable := []int{0, -1, math.MinInt}
	if strconv.IntSize == 64 { // a 32-bit int cannot hold a lifetime that overflows a Duration
		overflow := int64(math.MaxInt64/time.Second) + 1
		unusable = append(unusable, int(overflow), math.MaxInt)
	}
	for _, seconds := range unusable {
		t.Run(strconv.Itoa(seconds), func(t *testing.T) {
			synctest.Test(t, func(t *testing.T) {
				relay := newTestRelay(func(context.Context) (*nethernet.Credentials, error) {
					config := relayConfig()
					config.ExpirationInSeconds = seconds
					return config, nil
				})
				defer relay.shared.Close()
				wantLocal(t, relay.joinRelay)
				wantLocal(t, relay.joinRelay)
				relay.want(t, 2)
			})
		})
	}
}

// Serve warms a signed-in account's relay config once, and both sign-out and shutdown cancel the
// request and close its signaling before Serve returns.
func TestServeWarmsRelayForSignedInAccount(t *testing.T) {
	for _, signOut := range []bool{false, true} {
		t.Run(fmt.Sprintf("sign-out %t", signOut), func(t *testing.T) {
			account := authcache.NewAccount(t.Context(), "", oauth2.StaticTokenSource(&oauth2.Token{AccessToken: "unused"}), nil)
			defer account.Close()
			requested, ended := make(chan struct{}), make(chan struct{})
			var endedBy error // set before ended closes
			relay := newTestRelay(func(ctx context.Context) (*nethernet.Credentials, error) {
				close(requested)
				<-ctx.Done()
				endedBy = ctx.Err()
				close(ended)
				return nil, endedBy
			})
			stop := serveForRelay(t, Config{Account: account, relayDialer: relay.dial})
			awaitRelay(t, requested, "the signed-in warmup")
			if signOut {
				if err := account.Close(); err != nil {
					t.Fatal(err)
				}
				awaitRelay(t, ended, "sign-out to cancel the warmup")
				if !errors.Is(endedBy, context.Canceled) { // the request's own timeout also ends it
					t.Fatalf("the warmup ended with %v, want sign-out's context.Canceled", endedBy)
				}
			}
			stop()
			if dials, closes := relay.dials.Load(), relay.closes.Load(); dials != 1 || closes != 1 {
				t.Fatalf("Serve left %d signaling dials with %d closed, want 1 and 1", dials, closes)
			}
		})
	}
}

// A new sign-in's joins gather with a relay of their own, since the replaced account's ended with it.
func TestJoinsOfANewSignInGatherWithItsOwnRelay(t *testing.T) {
	synctest.Test(t, func(t *testing.T) {
		signIn := func() *authcache.Account {
			return authcache.NewAccount(t.Context(), "", oauth2.StaticTokenSource(&oauth2.Token{AccessToken: "unused"}), nil)
		}
		first, second := signIn(), signIn()
		defer second.Close()
		signaling := newTestRelay(func(context.Context) (*nethernet.Credentials, error) { return relayConfig(), nil })
		current := first
		relays := &accountRelays{
			lifetime: t.Context(), account: func() *authcache.Account { return current },
			dial: signaling.dial, logger: slog.New(slog.DiscardHandler),
		}
		defer relays.Close()
		_, relay := relays.current()
		wantSTUN(t, relay.join())
		if err := first.Close(); err != nil {
			t.Fatal(err)
		}
		_, relay = relays.current()
		wantLocal(t, relay.join())
		current = second
		account, relay := relays.current()
		if account != second {
			t.Fatal("the join signs in with another account than the current one")
		}
		wantSTUN(t, relay.join())
		signaling.want(t, 2)
	})
}

// A Serve that cannot listen takes its running relay request down with it, though the account and
// the caller's context live on.
func TestServeStartFailureStopsRelayRequest(t *testing.T) {
	dir := t.TempDir()
	occupied, err := streamnet.ListenSession(dir)
	if err != nil {
		t.Fatal(err)
	}
	defer occupied.Close()
	account := authcache.NewAccount(t.Context(), "", oauth2.StaticTokenSource(&oauth2.Token{AccessToken: "unused"}), nil)
	defer account.Close()
	relay := newTestRelay(func(ctx context.Context) (*nethernet.Credentials, error) {
		<-ctx.Done()
		return nil, ctx.Err()
	})
	err = Serve(t.Context(), Config{
		SocketDir: dir, Upstream: "127.0.0.1:1", Account: account, Logger: slog.New(slog.DiscardHandler), relayDialer: relay.dial,
	})
	if err == nil {
		t.Fatal("Serve listened on an occupied endpoint")
	}
	if dials, closes := relay.dials.Load(), relay.closes.Load(); dials != 1 || closes != 1 {
		t.Fatalf("Serve left %d signaling dials with %d closed, want 1 and 1", dials, closes)
	}
}

// A signed-out Serve requests no relay config.
func TestServeRequestsNoRelaySignedOut(t *testing.T) {
	relay := newTestRelay(func(context.Context) (*nethernet.Credentials, error) { return relayConfig(), nil })
	serveForRelay(t, Config{relayDialer: relay.dial})()
	if dials := relay.dials.Load(); dials != 0 {
		t.Fatalf("signed-out Serve dialed signaling %d times", dials)
	}
}

// serveForRelay runs Serve with cfg until stop, which returns once Serve has.
func serveForRelay(t *testing.T, cfg Config) (stop func()) {
	t.Helper()
	var output lockedBuffer
	cfg.SocketDir, cfg.Upstream, cfg.Logger = t.TempDir(), "127.0.0.1:1", slog.New(slog.NewTextHandler(&output, nil))
	ctx, cancel := context.WithCancel(t.Context())
	served := make(chan error, 1)
	go func() { served <- Serve(ctx, cfg) }()
	ready, stopWaiting := context.WithTimeout(t.Context(), testwait.DefaultTimeout)
	defer stopWaiting()
	if !output.waitFor(ready, "listener ready") {
		cancel()
		t.Fatalf("Serve was not ready:\n%s", output.String())
	}
	return func() {
		t.Helper()
		cancel()
		select {
		case err := <-served:
			if err != nil {
				t.Fatalf("Serve() = %v", err)
			}
		case <-time.After(testwait.DefaultTimeout):
			t.Fatal("Serve() did not stop after cancellation")
		}
	}
}

// awaitRelay fails t if event does not close in time.
func awaitRelay(t *testing.T, event <-chan struct{}, what string) {
	t.Helper()
	select {
	case <-event:
	case <-time.After(testwait.DefaultTimeout):
		t.Fatalf("timed out waiting for %s", what)
	}
}

package proxy

import (
	"context"
	"errors"
	"fmt"
	"log/slog"
	"math"
	"sync"
	"time"

	"github.com/df-mc/go-nethernet"
	"github.com/hashimthearab/rust-mcbe/core/authcache"
	"github.com/hashimthearab/rust-mcbe/core/internal/redact"
	"github.com/sandertv/gophertunnel/minecraft/service"
	"github.com/sandertv/gophertunnel/minecraft/service/signaling"
)

// relayFetchTimeout bounds one relay config request. When it passes, the join continues with
// local candidates only, as it does when the signaling service refuses the request.
const relayFetchTimeout = 10 * time.Second

// relayCloseTimeout bounds how long Close waits for signaling to close, inside the core's shutdown
// grace. A connection whose peer never answers the close ends on its own timeouts.
const relayCloseTimeout = time.Second

// relaySignaling is one signaling connection that a relay config is requested over.
type relaySignaling interface {
	AwaitCredentials(ctx context.Context) (*nethernet.Credentials, error)
	Close() error
}

// relayDialer opens the signaling connection for one relay config request.
type relayDialer func(ctx context.Context) (relaySignaling, error)

// playerMessagingRelay dials the Player Messaging signaling service as account.
func playerMessagingRelay(account service.TokenSource, logger *slog.Logger) relayDialer {
	return func(ctx context.Context) (relaySignaling, error) {
		conn, err := signaling.Dialer{Log: logger}.DialContext(ctx, account)
		if err != nil {
			return nil, err
		}
		return conn, nil
	}
}

// xboxRelay supplies a signed-in account's NetherNet relay config: the STUN and TURN servers the
// Player Messaging signaling service issues. Vanilla gathers candidates for every NetherNet
// connection with this config, including addressed joins signaled over HTTP, so peers behind NAT
// can reach each other. One xboxRelay is shared by the account's joins, which reach it through
// their own joinRelay. The config is kept in memory only, until it expires or the account closes.
type xboxRelay struct {
	ctx     context.Context // ends with the account, or earlier with Close
	cancel  context.CancelFunc
	dial    relayDialer
	logger  *slog.Logger
	now     func() time.Time
	workers sync.WaitGroup // requests, including closing their signaling

	mu     sync.Mutex
	latest *relayFetch // the running request or the last one's answer
}

// relayFetch is one relay config request; credentials is nil when it failed.
type relayFetch struct {
	done        chan struct{}
	credentials *nethernet.Credentials
	expires     time.Time
}

// newXboxRelay returns a relay that requests configs over dial until lifetime, the account's
// context, ends. It requests nothing before start.
func newXboxRelay(lifetime context.Context, dial relayDialer, logger *slog.Logger) *xboxRelay {
	ctx, cancel := context.WithCancel(lifetime)
	r := &xboxRelay{ctx: ctx, cancel: cancel, dial: dial, logger: logger, now: time.Now}
	context.AfterFunc(ctx, r.forget)
	return r
}

// Close cancels the running request, drops the config and waits up to relayCloseTimeout for
// signaling to close. Later requests fail without dialing.
func (r *xboxRelay) Close() {
	r.cancel()
	r.forget() // taking mu also orders Wait after any start that found the relay open
	closed := make(chan struct{})
	go func() {
		defer close(closed)
		r.workers.Wait()
	}()
	select {
	case <-closed:
	case <-time.After(relayCloseTimeout):
	}
}

// forget drops the config, or detaches the running request from later joins.
func (r *xboxRelay) forget() {
	r.mu.Lock()
	defer r.mu.Unlock()
	r.latest = nil
}

// start returns the running request or an unexpired config, and otherwise begins a request; a
// failed request is never returned again, so every later join asks anew. The request belongs to
// the account, so no join's cancellation ends it, and it completes by relayFetchTimeout even if
// its signaling does not.
func (r *xboxRelay) start() *relayFetch {
	r.mu.Lock()
	defer r.mu.Unlock()
	if latest := r.latest; latest != nil {
		select {
		case <-latest.done:
			if r.usable(latest) {
				return latest
			}
		default:
			return latest
		}
	}
	fetch := &relayFetch{done: make(chan struct{})}
	if r.ctx.Err() != nil {
		close(fetch.done)
		return fetch
	}
	r.latest = fetch
	r.workers.Go(func() { r.run(fetch) })
	return fetch
}

// usable reports whether a connection may gather with a completed request's config.
func (r *xboxRelay) usable(fetch *relayFetch) bool {
	return fetch.credentials != nil && r.ctx.Err() == nil && r.now().Before(fetch.expires)
}

// relayAnswer is what signaling returned for one request.
type relayAnswer struct {
	credentials *nethernet.Credentials
	err         error
}

// run completes fetch with signaling's answer, or without one when the request's time or the
// account ends first.
func (r *xboxRelay) run(fetch *relayFetch) {
	defer close(fetch.done)
	ctx, cancel := context.WithTimeout(r.ctx, relayFetchTimeout)
	defer cancel()
	answered := make(chan relayAnswer, 1)
	r.workers.Go(func() { r.request(ctx, answered) })
	var answer relayAnswer
	select {
	case answer = <-answered:
	case <-ctx.Done():
		answer.err = context.Cause(ctx)
	}
	var lifetime time.Duration
	if answer.err == nil {
		lifetime, answer.err = relayLifetime(answer.credentials)
	}
	if answer.err != nil {
		if r.ctx.Err() == nil {
			r.logger.Warn("NetherNet relay config unavailable; gathering local candidates only", "error", redact.Error(answer.err))
		}
		return
	}
	fetch.credentials, fetch.expires = answer.credentials, r.now().Add(lifetime)
}

// request asks for one relay config over its own signaling connection, answering before the
// graceful close, which has its own timeouts.
func (r *xboxRelay) request(ctx context.Context, answered chan<- relayAnswer) {
	var conn relaySignaling
	var answer relayAnswer
	answer.err = callSafely("requesting the relay config", func() (err error) {
		if conn, err = r.dial(ctx); err != nil {
			return err
		}
		answer.credentials, err = conn.AwaitCredentials(ctx)
		return err
	})
	answered <- answer
	if conn != nil {
		_ = callSafely("closing relay signaling", conn.Close)
	}
}

// accountRelays holds the relay of the account joins sign in with. A new sign-in's account gets its
// own, since a relay ends with its account.
type accountRelays struct {
	lifetime context.Context           // also ends every relay
	account  func() *authcache.Account // the current account; nil when signed out
	dial     relayDialer               // nil dials each account's signaling service
	logger   *slog.Logger

	mu    sync.Mutex
	owner *authcache.Account
	relay *xboxRelay
}

// current returns the account a join signs in with now and its relay, both nil when signed out. A new
// account's relay starts fetching its config at once.
func (r *accountRelays) current() (*authcache.Account, *xboxRelay) {
	r.mu.Lock()
	defer r.mu.Unlock()
	account := r.account()
	if account == r.owner {
		return r.owner, r.relay
	}
	r.owner, r.relay = account, nil
	if account == nil {
		return nil, nil
	}
	dial := r.dial
	if dial == nil {
		dial = playerMessagingRelay(account, r.logger)
	}
	r.relay = newXboxRelay(account.Context(), dial, r.logger)
	context.AfterFunc(r.lifetime, r.relay.cancel)
	r.relay.start()
	return r.owner, r.relay
}

// Close closes the current account's relay; an earlier one ended with its account.
func (r *accountRelays) Close() {
	r.mu.Lock()
	relay := r.relay
	r.mu.Unlock()
	if relay != nil {
		relay.Close()
	}
}

// relayLifetime returns how long credentials last. It refuses a lifetime that is not positive or
// does not fit a Duration, which would otherwise wrap.
func relayLifetime(credentials *nethernet.Credentials) (time.Duration, error) {
	if credentials == nil {
		return 0, errors.New("proxy: signaling returned no relay config")
	}
	seconds := int64(credentials.ExpirationInSeconds)
	if seconds <= 0 || seconds > int64(math.MaxInt64/time.Second) {
		return 0, fmt.Errorf("proxy: relay config lifetime of %d seconds is unusable", seconds)
	}
	return time.Duration(seconds) * time.Second, nil
}

// join returns a handle for one join and the transfers that follow it, or nil for a nil relay,
// which signed-out joins have.
func (r *xboxRelay) join() *joinRelay {
	if r == nil {
		return nil
	}
	return &joinRelay{shared: r}
}

// joinRelay is one join's view of its account's shared relay config. It remembers the request the
// join prefetched, so the join's first connection takes that request's answer, failed or not,
// instead of requesting again; a failure never reaches another join or a later connection.
type joinRelay struct {
	shared *xboxRelay

	mu         sync.Mutex
	prefetched *relayFetch
}

// start prefetches the relay config for this join's next connection.
func (j *joinRelay) start() *relayFetch {
	fetch := j.shared.start()
	j.mu.Lock()
	defer j.mu.Unlock()
	if j.prefetched == nil {
		j.prefetched = fetch
	}
	return fetch
}

// Credentials returns the relay config's STUN servers for one connection's candidate gathering,
// or nil when none could be obtained, which gathers local candidates only. A config that expired
// since it was prefetched, as slow authentication allows, is requested once more.
func (j *joinRelay) Credentials(ctx context.Context) (*nethernet.Credentials, error) {
	j.mu.Lock()
	fetch := j.prefetched
	j.prefetched = nil
	j.mu.Unlock()
	for range 2 {
		if fetch == nil {
			fetch = j.shared.start()
		}
		select {
		case <-fetch.done:
		case <-ctx.Done():
			return nil, ctx.Err()
		}
		if fetch.credentials == nil {
			return nil, nil
		}
		if j.shared.usable(fetch) {
			return stunOnly(fetch.credentials), nil
		}
		fetch = nil
	}
	return nil, nil
}

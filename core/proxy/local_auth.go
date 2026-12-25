package proxy

import (
	"context"
	"crypto/ecdsa"
	"errors"
	"net"
	"strings"
	"sync/atomic"
	"time"

	"github.com/sandertv/gophertunnel/minecraft"
	"github.com/sandertv/gophertunnel/minecraft/protocol/login"
	"github.com/sandertv/gophertunnel/minecraft/protocol/packet"
	"golang.org/x/oauth2"
)

// localBDSLoginError identifies a failure at a server on this device, before any transfer.
type localBDSLoginError struct {
	err             error
	beforeTransport bool
}

func (e *localBDSLoginError) Error() string { return e.err.Error() }
func (e *localBDSLoginError) Unwrap() error { return e.err }

// admitsOfflineRetry distinguishes unavailable account services from a refused login.
func (e *localBDSLoginError) admitsOfflineRetry() bool {
	var disconnect *minecraft.DisconnectPacketError
	if errors.As(e.err, &disconnect) {
		return disconnect.Reason == packet.DisconnectReasonHostWithoutKeys
	}
	return e.beforeTransport
}

// localBDSAuthNetwork records when account authentication has reached the local transport.
type localBDSAuthNetwork struct {
	localNetherNetNetwork
	started atomic.Bool
}

func (n *localBDSAuthNetwork) DialContext(ctx context.Context, address string) (net.Conn, error) {
	n.started.Store(true)
	return n.localNetherNetNetwork.DialContext(ctx, address)
}

func (n *localBDSAuthNetwork) DialContextIdentityProvider(ctx context.Context, address, token string, key *ecdsa.PrivateKey, provider string) (net.Conn, error) {
	n.started.Store(true)
	return n.localNetherNetNetwork.DialContextIdentityProvider(ctx, address, token, key, provider)
}

// loopbackAccountWait bounds account authentication for a same-device server, which can admit a
// local identity when account services hang instead of failing.
const loopbackAccountWait = 10 * time.Second

// errAccountWait ends a same-device login whose account authentication took too long.
var errAccountWait = errors.New("proxy: account authentication timed out for a server on this device")

// accountLogin is one account login to a same-device server. Its state settles once: either the
// login reaches the server or the wait for its authentication is abandoned.
type accountLogin struct {
	minecraft.Network
	state atomic.Uint32
}

const (
	accountAuthenticating uint32 = iota
	accountReachedServer
	accountAbandoned
)

// Select claims the login for the server, unless it was abandoned. The Dialer calls it once, when
// authentication is done.
func (l *accountLogin) Select(ctx context.Context, address string) (minecraft.Network, error) {
	if !l.state.CompareAndSwap(accountAuthenticating, accountReachedServer) {
		return nil, context.Canceled
	}
	if server, ok := l.Network.(addressedServerNetwork); ok { // a redial has no prepared transport
		return server.Select(ctx, address)
	}
	return l.Network, nil
}

// abandon gives up on authentication; it reports false once the login has reached the server.
func (l *accountLogin) abandon() bool {
	return l.state.CompareAndSwap(accountAuthenticating, accountAbandoned)
}

// dialLoopbackAccount dials an addressed same-device server with the account. Its error records
// whether authentication failed, or outlasted wait, before the last login reached the server.
func dialLoopbackAccount(
	ctx context.Context,
	network minecraft.Network,
	address string,
	wait time.Duration,
	dial func(context.Context, minecraft.Network, string) (*minecraft.Conn, error),
) (upstreamSession, error) {
	beforeTransport := false
	upstream, err := dialMinecraftUpstream(ctx, network, address, func(ctx context.Context, network minecraft.Network, address string) (*minecraft.Conn, error) {
		// A redial on a fresh transport authenticates again, so every dial is its own login.
		return dialWithPreparedTransport(ctx, network, address, func(ctx context.Context, network minecraft.Network, address string) (*minecraft.Conn, error) {
			attempt := &accountLogin{Network: network}
			ctx, cancel := context.WithCancelCause(ctx)
			defer cancel(nil)
			timer := time.AfterFunc(wait, func() {
				if attempt.abandon() {
					cancel(errAccountWait)
				}
			})
			defer timer.Stop()
			connection, err := dial(ctx, attempt, address)
			state := attempt.state.Load()
			beforeTransport = state != accountReachedServer
			if err != nil && state == accountAbandoned {
				err = errors.Join(errAccountWait, err)
			}
			return connection, err
		})
	})
	if err != nil {
		err = &localBDSLoginError{err: err, beforeTransport: beforeTransport}
	}
	return upstream, err
}

// localHopDialer confines a local retry's offline identity to its original address.
func localHopDialer(target *resolvedUpstreamTarget, address string, dialer minecraft.Dialer, account oauth2.TokenSource) minecraft.Dialer {
	if target.keylessFallback && !strings.EqualFold(address, target.address) && dialer.TokenSource == nil && account != nil {
		dialer.TokenSource = account
		dialer.IdentityData = login.IdentityData{}
	}
	return dialer
}

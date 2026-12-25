package proxy

import (
	"context"
	"crypto/ecdsa"
	"errors"
	"net"

	"github.com/hashimthearab/rust-mcbe/core/internal/joinprofile"
	"github.com/sandertv/gophertunnel/minecraft"
)

// preparedTransport overlaps an addressed server's probe with authentication. The dial waits for the
// login identity, which NetherNet proves during setup.
type preparedTransport struct {
	minecraft.Network // embedded as an interface, so a Dialer does not probe again
	bound             minecraft.NetherNetHTTP
	address           string
	cancel            context.CancelFunc
	done              chan struct{} // closed once bound and err are set
	err               error
}

func newPreparedTransport(ctx context.Context, network addressedServerNetwork, address string) *preparedTransport {
	ctx, cancel := context.WithCancel(ctx)
	prepared := &preparedTransport{Network: network, address: address, cancel: cancel, done: make(chan struct{})}
	go func() {
		defer close(prepared.done)
		prepared.bound, prepared.err = network.bind(ctx, address)
	}()
	return prepared
}

// DialContext is the signed-out dial.
func (prepared *preparedTransport) DialContext(ctx context.Context, address string) (net.Conn, error) {
	if err := prepared.wait(ctx, address); err != nil {
		return nil, err
	}
	return dialSignedOut(ctx, prepared.bound, address)
}

// DialContextIdentityProvider presents the login identity to the endpoint the probe found.
func (prepared *preparedTransport) DialContextIdentityProvider(ctx context.Context, address, token string, key *ecdsa.PrivateKey, identityProvider string) (net.Conn, error) {
	if err := prepared.wait(ctx, address); err != nil {
		return nil, err
	}
	defer joinprofile.Stage(ctx, "transport_dial")()
	return prepared.bound.DialContextIdentityProvider(ctx, address, token, key, identityProvider)
}

// wait returns once the probe has finished, with its error.
func (prepared *preparedTransport) wait(ctx context.Context, address string) error {
	joinprofile.Mark(ctx, "authentication_ready")
	if address != prepared.address {
		return errors.New("proxy: prepared transport target changed")
	}
	select {
	case <-ctx.Done():
		return ctx.Err()
	case <-prepared.done:
		if err := ctx.Err(); err != nil {
			return err
		}
		return prepared.err
	}
}

// close ends an unfinished probe.
func (prepared *preparedTransport) close() {
	prepared.cancel()
	<-prepared.done
}

// dialWithPreparedTransport probes an addressed server while dial authenticates. Other networks name
// their peer already and have nothing to prepare.
func dialWithPreparedTransport(
	ctx context.Context,
	network minecraft.Network,
	address string,
	dial func(context.Context, minecraft.Network, string) (*minecraft.Conn, error),
) (*minecraft.Conn, error) {
	addressed, ok := network.(addressedServerNetwork)
	if !ok {
		return dial(ctx, network, address)
	}
	prepared := newPreparedTransport(ctx, addressed, address)
	defer prepared.close()
	return dial(ctx, prepared, address)
}

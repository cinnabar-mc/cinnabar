package proxy

import (
	"context"
	"crypto/ecdsa"
	"errors"
	"fmt"
	"log/slog"
	"net"
	"testing"

	"github.com/df-mc/go-nethernet"
	"github.com/sandertv/go-raknet"
	"github.com/sandertv/gophertunnel/minecraft"
)

type setupFailure struct {
	minecraft.Network
	fail func() error
}

func (f setupFailure) DialContextIdentityProvider(context.Context, string, string, *ecdsa.PrivateKey, string) (net.Conn, error) {
	return nil, f.fail()
}

func TestAddressedICEClosedReachesSameServer(t *testing.T) {
	listener, err := raknet.Listen("127.0.0.1:0")
	if err != nil {
		t.Fatal(err)
	}
	defer listener.Close()
	address := listener.Addr().String()
	done := make(chan struct{})
	close(done)
	prepared := preparedTransport{
		Network:  remoteServerNetwork(slog.New(slog.DiscardHandler), nil, nil),
		address:  address,
		done:     done,
		selected: setupFailure{fail: func() error { return errors.New(iceClosed) }},
	}
	conn, err := prepared.DialContextIdentityProvider(t.Context(), address, "token", nil, "issuer")
	if err != nil {
		t.Fatal(err)
	}
	defer conn.Close()
	if _, ok := conn.(*raknet.Conn); !ok || conn.RemoteAddr().String() != address {
		t.Fatalf("got %T to %v, want RakNet to %s", conn, conn.RemoteAddr(), address)
	}
}

func TestAddressedICERecoveryBoundaries(t *testing.T) {
	const address = "127.0.0.1:19132"
	closed := errors.New(iceClosed)
	for _, tc := range []struct {
		name      string
		err       error
		cancel    bool
		wantDials int
	}{
		{name: "typed failure", err: fmt.Errorf("setup: %w", nethernet.ErrICEConnectFailed), wantDials: 1},
		{name: "leave", err: closed, cancel: true},
		{name: "decline", err: minecraft.ErrServerNotTrusted},
		{name: "ordinary close", err: net.ErrClosed},
		{name: "rejection", err: minecraft.DisconnectError("server full")},
		{name: "signaling error", err: fmt.Errorf("signal offer: %w", closed)},
		{name: "authentication", err: errors.New("identity refused")},
	} {
		t.Run(tc.name, func(t *testing.T) {
			ctx, cancel := context.WithCancel(t.Context())
			defer cancel()
			directErr := errors.New("direct unavailable")
			dials := 0
			network := remoteServerNetwork(slog.New(slog.DiscardHandler), nil, nil)
			network.RakNet.UpstreamDialer = transportDialerFunc(func(ctx context.Context, _, target string) (net.Conn, error) {
				dials++
				if _, bounded := ctx.Deadline(); !bounded || target != address {
					t.Errorf("unbounded or misdirected dial to %s", target)
				}
				return nil, directErr
			})
			done := make(chan struct{})
			close(done)
			prepared := preparedTransport{
				Network: network,
				address: address,
				done:    done,
				selected: setupFailure{fail: func() error {
					if tc.cancel {
						cancel()
					}
					return tc.err
				}},
			}
			want := tc.err
			if tc.wantDials > 0 {
				want = directErr
			}
			_, err := prepared.DialContextIdentityProvider(ctx, address, "token", nil, "issuer")
			if !errors.Is(err, want) || dials != tc.wantDials {
				t.Fatalf("err %v, direct dials %d", err, dials)
			}
		})
	}
}

package proxy

import (
	"context"
	"crypto/ecdsa"
	"errors"
	"fmt"
	"log/slog"
	"net"
	"net/http"
	"net/http/httptest"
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

func TestAddressedICEFailureReachesSameServer(t *testing.T) {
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
		selected: setupFailure{fail: func() error { return fmt.Errorf("setup: %w", nethernet.ErrICEConnectFailed) }},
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

type trustAnswer bool

func (answer trustAnswer) TrustServer(context.Context, string, *ecdsa.PublicKey) (bool, error) {
	return bool(answer), nil
}

func TestAddressedICERecoveryBoundaries(t *testing.T) {
	server := httptest.NewServer(http.HandlerFunc(func(http.ResponseWriter, *http.Request) {}))
	defer server.Close()
	address := server.Listener.Addr().String()
	iceFailed := fmt.Errorf("setup: %w", nethernet.ErrICEConnectFailed)
	for _, tc := range []struct {
		name                       string
		err                        error
		cancel, checkTrust, accept bool
		wantDials                  int
	}{
		{name: "typed failure", err: iceFailed, wantDials: 1},
		{name: "leave", err: iceFailed, cancel: true},
		{name: "slow trust redial", err: iceFailed, checkTrust: true, accept: true},
		{name: "decline", err: minecraft.ErrServerNotTrusted, checkTrust: true},
		{name: "ICE closed", err: errors.New("nethernet: ICE transport entered unrecoverable state: closed")},
		{name: "ordinary close", err: net.ErrClosed},
		{name: "rejection", err: minecraft.DisconnectError("server full")},
		{name: "authentication", err: errors.New("identity refused")},
	} {
		t.Run(tc.name, func(t *testing.T) {
			ctx, cancel := context.WithCancel(t.Context())
			defer cancel()
			directErr := errors.New("direct unavailable")
			dials := 0
			network := remoteServerNetwork(slog.New(slog.DiscardHandler), trustAnswer(tc.accept), nil)
			network.RakNet.UpstreamDialer = transportDialerFunc(func(ctx context.Context, _, target string) (net.Conn, error) {
				dials++
				if _, bounded := ctx.Deadline(); !bounded || target != address {
					t.Errorf("unbounded or misdirected dial to %s", target)
				}
				return nil, directErr
			})
			prepared := newPreparedTransport(ctx, network, address)
			defer prepared.finish(false)
			<-prepared.done
			httpDial, ok := prepared.selected.(minecraft.NetherNetHTTP)
			if !ok {
				t.Fatalf("selected %T, want HTTP", prepared.selected)
			}
			prepared.selected = setupFailure{fail: func() error {
				if tc.cancel {
					cancel()
				}
				if tc.checkTrust {
					if ok, err := httpDial.ServerTrust.TrustServer(ctx, address, nil); err != nil || ok != tc.accept {
						t.Fatalf("trust = %v, %v", ok, err)
					}
				}
				return tc.err
			}}
			conn, err := prepared.DialContextIdentityProvider(ctx, address, "token", nil, "issuer")
			if conn != nil || !errors.Is(err, tc.err) || dials != tc.wantDials || errors.Is(err, directErr) != (tc.wantDials > 0) {
				t.Fatalf("conn %T, err %v, direct dials %d", conn, err, dials)
			}
		})
	}
}

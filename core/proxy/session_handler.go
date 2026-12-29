package proxy

import (
	"context"
	"errors"
	"log/slog"
	"net"
	"net/http"
	"net/netip"
	"time"

	"github.com/hashimthearab/rust-mcbe/core/authcache"
	"github.com/pion/webrtc/v5"
	"github.com/sandertv/gophertunnel/minecraft"
	"github.com/sandertv/gophertunnel/minecraft/device"
)

// SessionHandlerConfig configures sessions served over connections the caller accepts, such as a web
// relay's, instead of the core's own session endpoint.
type SessionHandlerConfig struct {
	Account *authcache.Account // nil joins offline
	Logger  *slog.Logger
	// Dialer opens every upstream HTTP connection: NetherNet signaling, transfer hops included, and
	// URL pack downloads.
	Dialer UpstreamDialer
	// AllowPeer reports whether a server may be played at an address. NetherNet servers name their
	// own game addresses, which Dialer never sees, so both decide which hosts the handler reaches.
	AllowPeer func(netip.Addr) bool
	// SelectTarget maps a Connect's connect.v1 target to an address; nil rejects targeted Connects.
	SelectTarget func(ctx context.Context, kind, value string) (string, error)
	Device       *device.Profile // nil keeps the client's claimed device
	OnDisconnect func(DisconnectInfo)
	// ConnectProgress receives the join's live stage and pack download progress; a zero stage
	// ends it. Callbacks must return promptly.
	ConnectProgress func(ConnectProgress)
}

// UpstreamDialer opens connections to the hosts its owner lets a SessionHandler reach.
type UpstreamDialer interface {
	DialContext(ctx context.Context, network, address string) (net.Conn, error)
}

// SessionHandler serves one account's sessions. A targeted Connect replaces any pending transfer;
// a targetless Connect joins the transfer the previous session recorded.
type SessionHandler struct {
	server *sessionServer
}

// NewSessionHandler returns a handler that reaches only hosts cfg.Dialer and cfg.AllowPeer admit.
func NewSessionHandler(cfg SessionHandlerConfig) (*SessionHandler, error) {
	if cfg.Dialer == nil {
		return nil, errors.New("proxy: session handler dialer is required")
	}
	if cfg.AllowPeer == nil {
		return nil, errors.New("proxy: session handler peer policy is required")
	}
	logger := cfg.Logger
	if logger == nil {
		logger = slog.Default()
	}
	transfers := new(TransferState)
	prepared := newPreparedConnections("", cfg.Account, logger)
	prepared.httpClient = dialerHTTPClient(cfg.Dialer)
	prepared.addressNetwork = func() minecraft.Network {
		network := remoteServerNetwork(logger, nil, nil)
		network.HTTPClient = prepared.httpClient
		network.NetherNet.Dialer.API = peerFilteredAPI(cfg.AllowPeer)
		return network
	}
	prepared.connectProgress = cfg.ConnectProgress
	prepared.profileHash = (*authcache.Account).ProfileHash
	dial := func(_ context.Context, address string) (*resolvedUpstreamTarget, error) {
		return &resolvedUpstreamTarget{address: address}, nil
	}
	prepared.dialTarget = consumeTransferOnDial(prepared.dialTarget, transfers)
	prepared.resolveTarget = withPendingTransfer(transfers, func(ctx context.Context, address string, _ bool) (*resolvedUpstreamTarget, error) {
		return dial(ctx, address)
	}, func(context.Context) (*resolvedUpstreamTarget, error) {
		return nil, errors.New("proxy: session has no target")
	})
	var selectTarget func(ctx context.Context, kind, value string) (string, error)
	if cfg.SelectTarget != nil {
		selectTarget = func(ctx context.Context, kind, value string) (string, error) {
			address, err := cfg.SelectTarget(ctx, kind, value)
			if err == nil {
				transfers.Clear()
			}
			return address, err
		}
	}
	return &SessionHandler{server: &sessionServer{
		prepared:     prepared,
		transfers:    transfers,
		onDisconnect: cfg.OnDisconnect,
		selectTarget: selectTarget,
		dialTarget:   dial,
		device:       cfg.Device,
		logger:       logger,
	}}, nil
}

// peerFilteredAPI exchanges packets only with peers allow admits, whether a server names their
// address in its answer or checks connectivity from it.
func peerFilteredAPI(allow func(netip.Addr) bool) *webrtc.API {
	settings := netherNetDialSettings()
	settings.SetRemoteIPFilter(func(ip net.IP) bool {
		addr, ok := netip.AddrFromSlice(ip)
		return ok && allow(addr.Unmap())
	})
	return webrtc.NewAPI(webrtc.WithSettingEngine(settings))
}

// dialerHTTPClient returns a client whose every connection, redirect hops included, is opened by
// dialer; it ignores environment proxies, which would carry requests past the dialer.
func dialerHTTPClient(dialer UpstreamDialer) *http.Client {
	return &http.Client{Transport: &http.Transport{
		DialContext:         dialer.DialContext,
		ForceAttemptHTTP2:   true,
		TLSHandshakeTimeout: 10 * time.Second,
		IdleConnTimeout:     90 * time.Second,
	}}
}

// ServeConn serves legacy relay peers without a pack join identity or metadata support.
func (handler *SessionHandler) ServeConn(ctx context.Context, conn net.Conn) error {
	return handler.server.serveConnWithPacks(ctx, conn, &sessionPackDelivery{})
}

// Close ends upstream preparations still in flight; callers first end every ServeConn.
func (handler *SessionHandler) Close() error {
	handler.server.prepared.httpClient.CloseIdleConnections()
	return handler.server.prepared.shutdown()
}

// hopNetwork applies the relay's peer policy with fresh ICE credentials on every hop.
func (connections *preparedConnections) hopNetwork(target *resolvedUpstreamTarget, address string) minecraft.Network {
	if connections.addressNetwork != nil {
		return connections.addressNetwork()
	}
	return networkForAddress(target, address, connections.serverTrust)
}

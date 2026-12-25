package proxy

import (
	"context"
	"crypto/ecdsa"
	"crypto/elliptic"
	"crypto/rand"
	"errors"
	"io"
	"log/slog"
	"net/http"
	"net/http/httptest"
	"net/url"
	"reflect"
	"strconv"
	"strings"
	"sync"
	"testing"
	"time"

	"github.com/hashimthearab/rust-mcbe/core/internal/testwait"
	"github.com/sandertv/gophertunnel/minecraft"
	"github.com/sandertv/gophertunnel/minecraft/protocol"
	"github.com/sandertv/gophertunnel/minecraft/protocol/login"
	"golang.org/x/oauth2"
)

// stalledProbe answers no probe until its request is cancelled, then closes stopped.
func stalledProbe(started, stopped chan struct{}) addressedServerNetwork {
	network := remoteServerNetwork(slog.New(slog.DiscardHandler), nil, nil)
	var once, ended sync.Once
	network.HTTPClient = &http.Client{Transport: authTransport(func(request *http.Request) (*http.Response, error) {
		once.Do(func() { close(started) })
		<-request.Context().Done()
		ended.Do(func() { close(stopped) })
		return nil, request.Context().Err()
	})}
	return network
}

// Sign-in that fails first leaves no probe running.
func TestPreparedTransportCloseEndsAnUnfinishedProbe(t *testing.T) {
	started, stopped := make(chan struct{}), make(chan struct{})
	prepared := newPreparedTransport(t.Context(), stalledProbe(started, stopped), "play.example.test:19133")
	<-started
	prepared.close()
	<-stopped
	if !errors.Is(prepared.err, context.Canceled) {
		t.Fatalf("closed probe = %v, want context.Canceled", prepared.err)
	}
}

// A dial reports the probe's failure, its own cancellation, or an address other than the probed one.
func TestPreparedTransportReportsWhyItCannotDial(t *testing.T) {
	missing := httptest.NewServer(http.NotFoundHandler())
	defer missing.Close()
	address := missing.Listener.Addr().String()
	prepared := newPreparedTransport(t.Context(), remoteServerNetwork(slog.New(slog.DiscardHandler), nil, nil), address)
	defer prepared.close()
	if conn, err := prepared.DialContext(t.Context(), address); conn != nil || !errors.Is(err, minecraft.ErrNoNetherNetEndpoint) {
		t.Fatalf("dial without signaling = %T, %v", conn, err)
	}
	if conn, err := prepared.DialContext(t.Context(), "other.example.test:19132"); conn != nil || err == nil {
		t.Fatalf("dial to another address = %T, %v", conn, err)
	}

	started, stopped := make(chan struct{}), make(chan struct{})
	stalled := newPreparedTransport(t.Context(), stalledProbe(started, stopped), address)
	defer stalled.close()
	ctx, cancel := context.WithCancel(t.Context())
	cancel()
	if conn, err := stalled.DialContext(ctx, address); conn != nil || !errors.Is(err, context.Canceled) {
		t.Fatalf("cancelled dial = %T, %v", conn, err)
	}
}

// Networks that already name their peer reach the Dialer unwrapped.
func TestPreparedTransportLeavesSignaledNetworksUntouched(t *testing.T) {
	_, err := dialWithPreparedTransport(t.Context(), scopedNetherNetNetwork{}, "1234", func(_ context.Context, actual minecraft.Network, _ string) (*minecraft.Conn, error) {
		if _, ok := actual.(scopedNetherNetNetwork); !ok {
			t.Fatalf("signaled network was wrapped in %T", actual)
		}
		return nil, nil
	})
	if err != nil {
		t.Fatal(err)
	}
}

// The probe of an addressed server runs while authentication is still pending, and the dial then
// presents the login identity.
func TestAddressedServerProbesDuringAuthenticationAndDialsNetherNetWithIdentity(t *testing.T) {
	probed := make(chan struct{}, 1)
	offers := make(chan string, 1)
	server := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		if r.Method == http.MethodGet && r.URL.Path == "/v1/join" {
			probed <- struct{}{}
			return
		}
		body, _ := io.ReadAll(r.Body)
		offers <- string(body)
		http.Error(w, "fixture ends the negotiation", http.StatusInternalServerError)
	}))
	defer server.Close()
	address := server.Listener.Addr().String()
	prepared := newPreparedTransport(t.Context(), remoteServerNetwork(slog.New(slog.DiscardHandler), nil, nil), address)
	defer prepared.close()
	select {
	case <-probed:
	case <-time.After(2 * time.Second):
		t.Fatal("probe did not start before authentication finished")
	}

	key, err := ecdsa.GenerateKey(elliptic.P384(), rand.Reader)
	if err != nil {
		t.Fatal(err)
	}
	ctx, cancel := context.WithTimeout(t.Context(), 10*time.Second)
	defer cancel()
	if conn, err := prepared.DialContextIdentityProvider(ctx, address, syntheticMultiplayerToken(t, &key.PublicKey), key, "https://authorization.example/"); err == nil {
		_ = conn.Close()
		t.Fatal("dial succeeded against a fixture that rejects the offer")
	}
	select {
	case offer := <-offers:
		if !strings.Contains(offer, "a=identity") {
			t.Fatal("NetherNet offer omitted the login identity")
		}
	default:
		t.Fatal("dial never signaled a NetherNet offer")
	}
}

// olderProtocol is a login protocol other than the default.
type olderProtocol struct{ minecraft.Protocol }

func (olderProtocol) ID() int32   { return 321 }
func (olderProtocol) Ver() string { return "1.2.3" }

type authTransport func(*http.Request) (*http.Response, error)

func (transport authTransport) RoundTrip(request *http.Request) (*http.Response, error) {
	return transport(request)
}

// A probe names the client the login will, both when prepared during authentication and when the
// signed-out dial probes for itself.
func TestProbeReportsLoginClient(t *testing.T) {
	pinned := minecraft.DefaultProtocol
	for _, tc := range []struct {
		name     string
		protocol minecraft.Protocol
		client   login.ClientData
		version  string
		id       int32
		platform protocol.DeviceOS
	}{
		{"session device", pinned, login.ClientData{DeviceOS: protocol.DeviceIOS}, pinned.Ver(), pinned.ID(), protocol.DeviceIOS},
		{"claimed version", nil, login.ClientData{DeviceOS: protocol.DeviceWin10, GameVersion: "9.8.7"}, "9.8.7", pinned.ID(), protocol.DeviceWin10},
		{"older protocol", olderProtocol{pinned}, login.ClientData{DeviceOS: protocol.DeviceOSX}, "1.2.3", 321, protocol.DeviceOSX},
		{"no device", nil, login.ClientData{}, pinned.Ver(), pinned.ID(), protocol.DeviceAndroid},
	} {
		for _, mode := range []struct {
			name               string
			signedIn, loopback bool
		}{{name: "signed out"}, {name: "signed in", signedIn: true}, {name: "signed in on this device", signedIn: true, loopback: true}} {
			t.Run(tc.name+"/"+mode.name, func(t *testing.T) {
				probes, probed := make(chan url.Values, 1), make(chan struct{})
				server := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
					if r.Method != http.MethodGet || r.URL.Path != "/v1/join" {
						http.Error(w, "fixture ends the negotiation", http.StatusInternalServerError)
						return
					}
					select {
					case probes <- r.URL.Query():
						close(probed)
					default:
					}
				}))
				defer server.Close()
				dialer := minecraft.Dialer{Protocol: tc.protocol, ClientData: tc.client}
				if mode.signedIn {
					dialer.TokenSource = oauth2.StaticTokenSource(&oauth2.Token{})
					dialer.HTTPClient = &http.Client{Transport: authTransport(func(r *http.Request) (*http.Response, error) {
						select {
						case <-probed:
						case <-r.Context().Done():
						}
						return &http.Response{StatusCode: http.StatusForbidden, Body: http.NoBody, Request: r}, nil
					})}
				}
				logger := slog.New(slog.DiscardHandler)
				address := server.Listener.Addr().String()
				target := &resolvedUpstreamTarget{address: address, network: remoteServerNetwork(logger, nil, nil), keylessFallback: mode.loopback}
				ctx, cancel := context.WithTimeout(t.Context(), testwait.DefaultTimeout)
				defer cancel()
				if _, err := newPreparedConnections("", nil, logger).dialTarget(ctx, target, dialer); err == nil {
					t.Fatal("dial succeeded against a fixture that ends every join")
				}
				select {
				case got := <-probes:
					got.Del("id")
					want := url.Values{"version": {tc.version}, "protocol": {strconv.Itoa(int(tc.id))}, "platform": {strconv.Itoa(int(tc.platform))}}
					if !reflect.DeepEqual(got, want) {
						t.Fatalf("probe reported %v, want %v", got, want)
					}
				default:
					t.Fatal("dial never probed the server")
				}
			})
		}
	}
}

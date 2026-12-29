package proxy

import (
	"context"
	"crypto/ecdsa"
	"crypto/elliptic"
	"crypto/rand"
	"encoding/base64"
	"errors"
	"io"
	"log/slog"
	"net"
	"net/http"
	"net/http/httptest"
	"testing"

	"github.com/df-mc/go-nethernet"
	"github.com/df-mc/go-nethernet/discovery"
	"github.com/hashimthearab/rust-mcbe/core/internal/testwait"
	"github.com/pion/sdp/v3"
	"github.com/sandertv/gophertunnel/minecraft"
)

// Inspect the actual SDP before any peer answers. A retry or transfer must not
// reuse the previous ICE password, even if the signaling transport is shared.
func TestNetherNetCustomOffers(t *testing.T) {
	offers := make(chan string, 1)
	server := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		if r.Method == http.MethodPost {
			body, err := io.ReadAll(r.Body)
			if err != nil {
				t.Error(err)
			}
			select {
			case offers <- string(body):
			default:
				t.Error("unexpected second offer for a single dial")
			}
			http.Error(w, "end negotiation", http.StatusBadRequest)
		}
	}))
	defer server.Close()
	address := server.Listener.Addr().String()
	passwords := make(map[string]bool)
	check := func(t *testing.T, dial func(context.Context)) {
		t.Helper()
		for range 2 {
			ctx, cancel := context.WithTimeout(t.Context(), testwait.DefaultTimeout)
			dial(ctx)
			cancel()
			var offer sdp.SessionDescription
			select {
			case body := <-offers:
				if err := offer.UnmarshalString(body); err != nil {
					t.Fatal(err)
				}
			default:
				t.Fatal("no offer")
			}
			if len(offer.MediaDescriptions) != 1 {
				t.Fatal("expected a single data channel description")
			}
			media := offer.MediaDescriptions[0]
			ufrag, _ := media.Attribute("ice-ufrag")
			pwd, _ := media.Attribute("ice-pwd")
			_, uerr := base64.RawStdEncoding.DecodeString(ufrag)
			_, perr := base64.RawStdEncoding.DecodeString(pwd)
			if len(ufrag) != 4 || len(pwd) != 24 || uerr != nil || perr != nil {
				t.Fatalf("expected 4 and 24 ICE characters, got lengths %d and %d", len(ufrag), len(pwd))
			}
			if passwords[pwd] {
				t.Fatal("two offers share an ICE password")
			}
			passwords[pwd] = true
		}
	}
	t.Run("default dialer", func(t *testing.T) {
		network := remoteServerNetwork(slog.New(slog.DiscardHandler), nil, nil)
		check(t, func(ctx context.Context) { _, _ = network.DialContext(ctx, address) })
	})
	t.Run("login identity", func(t *testing.T) {
		key, err := ecdsa.GenerateKey(elliptic.P384(), rand.Reader)
		if err != nil {
			t.Fatal(err)
		}
		token := syntheticMultiplayerToken(t, &key.PublicKey)
		target := resolveLocalHTTP(t, address, true)
		network := target.network.(localNetherNetNetwork)
		check(t, func(ctx context.Context) {
			_, _ = network.DialContextIdentity(ctx, target.address, "", key)
		})
		check(t, func(ctx context.Context) {
			_, _ = network.DialContextIdentityProvider(ctx, target.address, token, key, "https://authorization.example/")
		})
	})
	for _, loopback := range []bool{false, true} {
		t.Run(map[bool]string{false: "local", true: "loopback"}[loopback], func(t *testing.T) {
			target := resolveLocalHTTP(t, address, loopback)
			check(t, func(ctx context.Context) { _, _ = target.network.DialContext(ctx, target.address) })
		})
	}
	t.Run("LAN", func(t *testing.T) {
		signal := &offerRecorder{oneServerSignaling: newOneServerSignaling(t.Context()), offers: offers}
		lan := &fakeLANWorlds{world: minecraft.LANWorld{NetworkID: 42, ServerData: discovery.ServerData{AcceptsSelfSignedAuth: true}}, signaling: signal}
		target, err := resolveLANTarget(t.Context(), "lan/42", lan, nil, nil)
		if err != nil {
			t.Fatal(err)
		}
		defer target.close()
		check(t, func(ctx context.Context) { _, _ = target.network.DialContext(ctx, target.address) })
	})
	t.Run("web relay", func(t *testing.T) {
		handler, err := NewSessionHandler(SessionHandlerConfig{Dialer: new(net.Dialer), AllowPeer: allowAnyPeer, Logger: slog.New(slog.DiscardHandler)})
		if err != nil {
			t.Fatal(err)
		}
		defer handler.Close()
		for _, entry := range []string{address, "entry.example:19132"} {
			target, err := handler.server.dialTarget(t.Context(), entry)
			if err != nil {
				t.Fatal(err)
			}
			check(t, func(ctx context.Context) {
				_, _ = handler.server.prepared.hopNetwork(target, address).DialContext(ctx, address)
			})
		}
	})
}

type offerRecorder struct {
	*oneServerSignaling
	offers chan<- string
}

func (s *offerRecorder) Signal(_ context.Context, signal *nethernet.Signal) error {
	if signal.Type == nethernet.SignalTypeOffer {
		s.offers <- signal.Data
		return errors.New("end negotiation")
	}
	return nil
}

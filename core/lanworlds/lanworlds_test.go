package lanworlds

import (
	"context"
	"log/slog"
	"net"
	"sync/atomic"
	"testing"
	"testing/synctest"
	"time"

	"github.com/df-mc/go-nethernet/discovery"
	"github.com/hashimthearab/rust-mcbe/core/internal/bridgecontract"
	"github.com/hashimthearab/rust-mcbe/core/internal/testwait"
	"github.com/sandertv/gophertunnel/minecraft"
)

// A fake responder appears once while answering, however often it answers, and drops out after it
// stops.
func TestFakeLANResponderAppearsOnceAndExpires(t *testing.T) {
	netherNetAddr := freeUDPAddr(t)
	netherNet, err := discovery.ListenConfig{}.Listen(netherNetAddr.String())
	if err != nil {
		t.Fatalf("discovery.Listen: %v", err)
	}
	netherNet.ServerData(&discovery.ServerData{ServerName: "Host", LevelName: "LAN World", Version: "1.26.60",
		GameType: 1, PlayerCount: 1, MaxPlayerCount: 8, AcceptsSelfSignedAuth: true, ConnectionType: 4})
	service := newService(func() (Browser, error) {
		return minecraft.LANBrowserConfig{
			NetherNetAddress: netherNetAddr,
			Log:              slog.New(slog.DiscardHandler),
		}.Browse()
	}, slog.New(slog.DiscardHandler))
	defer service.Close()

	worlds := func() []bridgecontract.LANWorld {
		list, err := service.Worlds()
		if err != nil {
			t.Fatalf("Worlds: %v", err)
		}
		return list
	}
	testwait.Eventually(t, testwait.DefaultTimeout, "the responder listed", func() bool { return len(worlds()) == 1 })
	// Another discovery broadcast passes without adding a row.
	if testwait.WaitUntil(3*time.Second, func() bool { return len(worlds()) != 1 }) {
		t.Fatalf("worlds = %+v, want exactly one row", worlds())
	}
	world := worlds()[0]
	if world.LevelName != "LAN World" || world.ServerName != "Host" || world.GameMode != "Creative" || world.MaxPlayers != 8 {
		t.Fatalf("world = %+v", world)
	}

	_ = netherNet.Close()
	testwait.Eventually(t, 15*time.Second, "the silent responder to expire", func() bool { return len(worlds()) == 0 })
}

// The browser opens on the first listing, stays open while a join holds it, and closes once the
// launcher has stopped listing for the idle timeout.
func TestBrowserClosesWhenIdleAndUnheld(t *testing.T) {
	synctest.Test(t, func(t *testing.T) {
		var opened, closed atomic.Int32
		browser := &fakeBrowser{worlds: []minecraft.LANWorld{{NetworkID: 7, ServerName: "h", LevelName: "w"}}, closed: &closed}
		service := newService(func() (Browser, error) {
			opened.Add(1)
			return browser, nil
		}, slog.New(slog.DiscardHandler))
		defer service.Close()

		if _, err := service.Worlds(); err != nil || opened.Load() != 1 {
			t.Fatalf("Worlds() = %v after %d opens", err, opened.Load())
		}
		_, _, release, err := service.Find(t.Context(), 7)
		if err != nil {
			t.Fatalf("Find: %v", err)
		}
		time.Sleep(2 * idleTimeout)
		synctest.Wait()
		if closed.Load() != 0 {
			t.Fatal("closed the browser a join still holds")
		}
		release()
		time.Sleep(idleTimeout + time.Second)
		synctest.Wait()
		if closed.Load() != 1 {
			t.Fatalf("closes = %d after the idle timeout, want 1", closed.Load())
		}
		if _, err := service.Worlds(); err != nil || opened.Load() != 2 {
			t.Fatalf("Worlds() = %v after %d opens, want a reopened browser", err, opened.Load())
		}
	})
}

// A join waits for its world to answer and fails once the context ends without it.
func TestFindFailsForAWorldThatNeverAnswers(t *testing.T) {
	synctest.Test(t, func(t *testing.T) {
		service := newService(func() (Browser, error) { return &fakeBrowser{closed: new(atomic.Int32)}, nil }, slog.New(slog.DiscardHandler))
		defer service.Close()
		ctx, cancel := context.WithTimeout(t.Context(), 5*time.Second)
		defer cancel()
		if _, _, _, err := service.Find(ctx, 9); err == nil {
			t.Fatal("Find returned a world that never answered")
		}
		if service.leases != 0 {
			t.Fatalf("leases = %d after a failed Find", service.leases)
		}
	})
}

// A world joins by its network ID, and a negative advertised player count reads as none.
func TestWireWorldAddressAndPlayers(t *testing.T) {
	world := wireWorld(minecraft.LANWorld{NetworkID: 12345, PlayerCount: -1})
	if world.Address != bridgecontract.LANTargetPrefix+"12345" || world.Players != 0 {
		t.Fatalf("row = %+v", world)
	}
}

// fakeBrowser lists fixed worlds and counts closes.
type fakeBrowser struct {
	worlds []minecraft.LANWorld
	closed *atomic.Int32
}

func (b *fakeBrowser) Worlds() []minecraft.LANWorld   { return b.worlds }
func (b *fakeBrowser) NetherNet() *discovery.Listener { return nil }
func (b *fakeBrowser) Close() error {
	b.closed.Add(1)
	return nil
}

// freeUDPAddr returns a loopback UDP address that was free a moment ago.
func freeUDPAddr(t *testing.T) *net.UDPAddr {
	t.Helper()
	conn, err := net.ListenPacket("udp4", "127.0.0.1:0")
	if err != nil {
		t.Fatalf("ListenPacket: %v", err)
	}
	defer conn.Close()
	return conn.LocalAddr().(*net.UDPAddr)
}

// LAN target values name a NetherNet network ID.
func TestParseTarget(t *testing.T) {
	if id, ok := ParseTarget("12345"); !ok || id != 12345 {
		t.Fatalf("ParseTarget(id) = %d, %t", id, ok)
	}
	for _, bad := range []string{"", "0", "abc", "192.168.1.4:19132"} {
		if _, ok := ParseTarget(bad); ok {
			t.Fatalf("ParseTarget(%q) accepted", bad)
		}
	}
}

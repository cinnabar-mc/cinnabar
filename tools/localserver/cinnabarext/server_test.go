package cinnabarext

import (
	"errors"
	"io/fs"
	"os"
	"path/filepath"
	"slices"
	"strconv"
	"strings"
	"sync"
	"testing"
	"time"

	"github.com/sandertv/gophertunnel/minecraft/resource"
)

// testStart is the test servers' clock when they start.
var testStart = time.Unix(1_700_000_000, 0)

// testClock is a clock that tests move.
type testClock struct {
	mu  sync.Mutex
	now time.Time
}

func (c *testClock) Now() time.Time {
	c.mu.Lock()
	defer c.mu.Unlock()
	return c.now
}

func (c *testClock) Advance(d time.Duration) {
	c.mu.Lock()
	defer c.mu.Unlock()
	c.now = c.now.Add(d)
}

// countingReader is deterministic randomness: the bytes 0, 1, 2, … in turn.
type countingReader struct{ next byte }

func (r *countingReader) Read(p []byte) (int, error) {
	for i := range p {
		p[i] = r.next
		r.next++
	}
	return len(p), nil
}

// goldenBundle is the bundle of the golden manifest, with the digest and size that the golden
// offer gives the real .cxb that `cinnabar-cxb write-fixtures` builds.
func goldenBundle(t *testing.T) Bundle {
	t.Helper()
	var manifest Manifest
	decodeGolden(t, "manifest_payload.json", &manifest)
	var offer Offer
	decodeGolden(t, "offer_payload.json", &offer)
	return Bundle{Manifest: manifest, Digest: offer.Packages[0].Digest, Bytes: offer.Packages[0].Bytes}
}

// testConfig offers the golden bundle under the fixture server seed and the golden audience and
// revision, on a test clock with counting randomness.
func testConfig(t *testing.T) (Config, *testClock) {
	t.Helper()
	_, key, _ := testKeys(t)
	var golden Offer
	decodeGolden(t, "offer_payload.json", &golden)
	clock := &testClock{now: testStart}
	return Config{
		Key:      key,
		Audience: golden.Audience,
		Revision: golden.Revision,
		Bundles:  []Bundle{goldenBundle(t)},
		Now:      clock.Now,
		Rand:     &countingReader{},
	}, clock
}

// testServer is a Server for testConfig changed by change.
func testServer(t *testing.T, change func(*Config)) (*Server, *testClock) {
	t.Helper()
	cfg, clock := testConfig(t)
	if change != nil {
		change(&cfg)
	}
	s, err := New(cfg)
	if err != nil {
		t.Fatal(err)
	}
	return s, clock
}

// markerOffer verifies the server's marker as the client does and returns its offer and digest.
func markerOffer(t *testing.T, marker Marker) (Offer, string) {
	t.Helper()
	var offer Offer
	digest, err := marker.Offer.Verify(marker.ServerKey, OfferDomain, MaxMarkerBytes/2, &offer)
	if err != nil {
		t.Fatalf("the marker does not verify: %v", err)
	}
	if offer.ServerKey != marker.ServerKey {
		t.Fatalf("offer key %s, marker key %s", offer.ServerKey, marker.ServerKey)
	}
	return offer, digest
}

// The signed offer names every bundle by id, publisher, digest and size at a URL of the reserved
// delivery origin, asks for what the bundles' manifests need.
func TestNewServerOffersItsBundles(t *testing.T) {
	cfg, _ := testConfig(t)
	another := goldenBundle(t)
	renamed("another")(&another.Manifest)
	another.Manifest.Permissions = NewPermissions(PermissionUI)
	another.Digest = strings.Repeat("ab", 32)
	cfg.Bundles = append(cfg.Bundles, another)
	s, err := New(cfg)
	if err != nil {
		t.Fatal(err)
	}
	marker := s.Marker()
	if encoded, err := Encode(marker); err != nil || len(encoded) > MaxMarkerBytes {
		t.Fatalf("marker of %d bytes, %v", len(encoded), err)
	}
	offer, _ := markerOffer(t, marker)
	_, key, _ := testKeys(t)
	switch {
	case offer.ServerKey != PublicKey(key):
		t.Errorf("server key %s", offer.ServerKey)
	case offer.Version != WireVersion || offer.Carrier != Carrier:
		t.Errorf("version %d, carrier %q", offer.Version, offer.Carrier)
	case offer.Audience != cfg.Audience || offer.Revision != cfg.Revision:
		t.Errorf("audience %q, revision %d", offer.Audience, offer.Revision)
	case offer.Fallback == "" || len(offer.Fallback) > MaxFallbackBytes:
		t.Errorf("fallback %q", offer.Fallback)
	}
	scope := offer.Scope
	union := cfg.Bundles[0].Manifest.Permissions | another.Manifest.Permissions
	if scope.Permissions != union || !slices.Equal(scope.Origins, []string{DeliveryOrigin}) || scope.GPUBytes != MediaGPUBytes {
		t.Errorf("scope %+v, want permissions %v and origins [%s]", scope, union.List(), DeliveryOrigin)
	}
	if guest := min(scope.MemoryBytes/uint64(len(cfg.Bundles)), MaxGuestMemory); guest == 0 || scope.MemoryBytes > MaxSessionMemory {
		t.Errorf("memory %d: each guest gets %d", scope.MemoryBytes, guest)
	}
	var want []PackageOffer
	for _, b := range cfg.Bundles {
		want = append(want, PackageOffer{
			ID:           b.Manifest.ID,
			PublisherKey: b.Manifest.PublisherKey,
			Digest:       b.Digest,
			Bytes:        b.Bytes,
			URL:          DeliveryOrigin + "/" + b.Digest + ".cxb",
		})
	}
	if !slices.Equal(offer.Packages, want) {
		t.Errorf("packages %+v, want %+v", offer.Packages, want)
	}
}

// Media origins join the delivery origin, and a scene or media bundle asks for surface memory.
func TestNewServerOffersMediaOriginsAndSurfaceMemory(t *testing.T) {
	const media = "https://127.0.0.1:19443"
	s, _ := testServer(t, func(cfg *Config) {
		cfg.MediaOrigins = []string{media, DeliveryOrigin}
		cfg.Bundles[0].Manifest.Permissions |= NewPermissions(PermissionMedia)
	})
	offer, _ := markerOffer(t, s.Marker())
	if !slices.Equal(offer.Scope.Origins, []string{media, DeliveryOrigin}) || offer.Scope.GPUBytes != MediaGPUBytes {
		t.Errorf("scope %+v, want origins [%s %s] and %d GPU bytes", offer.Scope, media, DeliveryOrigin, MediaGPUBytes)
	}
}

// A delivery directory names every package by its digest, and the scope holds its origin as the
// client writes it.
func TestNewServerOffersTheDeliveryDirectory(t *testing.T) {
	for _, c := range []struct{ directory, origin string }{
		{"https://mods.example.com", "https://mods.example.com"},
		{"https://mods.example.com:8443/a/b", "https://mods.example.com:8443"},
		{"https://mods.example.com:8443/a/b/", "https://mods.example.com:8443"},
		{"https://mods.example.com:443/a", "https://mods.example.com"},
		{"https://Mods.Example.com:08443/a", "https://mods.example.com:8443"},
	} {
		s, _ := testServer(t, func(cfg *Config) { cfg.DeliveryURL = c.directory })
		offer, _ := markerOffer(t, s.Marker())
		if !slices.Equal(offer.Scope.Origins, []string{c.origin}) {
			t.Errorf("%s: origins %v, want %s", c.directory, offer.Scope.Origins, c.origin)
		}
		for _, p := range offer.Packages {
			if want := strings.TrimSuffix(c.directory, "/") + "/" + p.Digest + ".cxb"; p.URL != want {
				t.Errorf("%s: package URL %s, want %s", c.directory, p.URL, want)
			}
		}
	}
}

// Startup refuses a delivery URL the client would refuse, without repeating it: it may hold
// credentials.
func TestNewServerRejectsDeliveryURLs(t *testing.T) {
	for _, c := range []struct{ directory, reason string }{
		{"http://mods.example.com", "HTTPS directory"},
		{"https://a:secret@mods.example.com", "HTTPS directory"},
		{"https://mods.example.com/?key=secret", "HTTPS directory"},
		{"https://mods.example.com/#secret", "HTTPS directory"},
		{"https:///secret", "host name"},
		{"https://192.168.1.2/secret", "host name"},
		{"https://[2001:db8::1]/secret", "host name"},
		{"https://mods.example.com:0/secret", "invalid port"},
		{"https://mods.example.com:65536/secret", "invalid port"},
		{"https://mods.example.com/secret" + strings.Repeat("a", MaxURLBytes), "over the client's"},
	} {
		cfg, _ := testConfig(t)
		cfg.DeliveryURL = c.directory
		_, err := New(cfg)
		if err == nil || !strings.Contains(err.Error(), c.reason) || strings.Contains(err.Error(), "secret") {
			t.Errorf("%.60s: error %v, want %q", c.directory, err, c.reason)
		}
	}
}

// Startup refuses an offer the client would refuse or could not reach.
func TestNewServerRejects(t *testing.T) {
	tooMany := func(cfg *Config) {
		for i := range MaxBundles {
			b := goldenBundle(t)
			renamed("b" + string(rune('a'+i)))(&b.Manifest)
			cfg.Bundles = append(cfg.Bundles, b)
		}
	}
	for _, c := range []struct {
		name   string
		change func(*Config)
	}{
		{"an audience without a port", func(cfg *Config) { cfg.Audience = "127.0.0.1" }},
		{"an audience on port 0", func(cfg *Config) { cfg.Audience = "127.0.0.1:0" }},
		{"an audience in upper case", func(cfg *Config) { cfg.Audience = "LOCALHOST:19132" }},
		{"an audience with a padded port", func(cfg *Config) { cfg.Audience = "127.0.0.1:019132" }},
		{"no bundles", func(cfg *Config) { cfg.Bundles = nil }},
		{"too many bundles", tooMany},
		{"a bundle twice", func(cfg *Config) { cfg.Bundles = append(cfg.Bundles, cfg.Bundles[0]) }},
		{"no key", func(cfg *Config) { cfg.Key = nil }},
	} {
		t.Run(c.name, func(t *testing.T) {
			cfg, _ := testConfig(t)
			c.change(&cfg)
			if _, err := New(cfg); err == nil {
				t.Fatal("accepted")
			}
		})
	}
}

// The revision goes up by one per start and is never reset: a file that does not hold a
// revision fails startup instead of offering a lower one.
func TestNextRevisionNeverDecreases(t *testing.T) {
	path := filepath.Join(t.TempDir(), "world", RevisionFile)
	for want := uint64(1); want <= 2; want++ {
		if got, err := NextRevision(path); err != nil || got != want {
			t.Fatalf("revision %d, %v; want %d", got, err, want)
		}
	}
	if data, err := os.ReadFile(path); err != nil || strings.TrimSpace(string(data)) != "2" {
		t.Fatalf("stored %q, %v", data, err)
	}
	for _, bad := range []string{"garbage", "-1", "18446744073709551615"} {
		if err := os.WriteFile(path, []byte(bad), 0o644); err != nil {
			t.Fatal(err)
		}
		if got, err := NextRevision(path); err == nil {
			t.Fatalf("after %q: revision %d", bad, got)
		}
		if data, _ := os.ReadFile(path); string(data) != bad {
			t.Fatalf("after %q the file holds %q", bad, data)
		}
	}
}

// A revision kept in an earlier file carries over: the next one follows the highest, and the
// earlier file goes once path holds it. An earlier file that holds no revision fails, changing
// nothing.
func TestNextRevisionContinuesEarlierFiles(t *testing.T) {
	dir := t.TempDir()
	path, earlier := filepath.Join(dir, "key.revision"), filepath.Join(dir, "world", RevisionFile)
	for _, c := range []struct{ path, earlier, want string }{{"3", "7", "8"}, {"9", "2", "10"}} {
		if err := os.WriteFile(path, []byte(c.path), 0o644); err != nil {
			t.Fatal(err)
		}
		if err := os.MkdirAll(filepath.Dir(earlier), 0o755); err != nil {
			t.Fatal(err)
		}
		if err := os.WriteFile(earlier, []byte(c.earlier), 0o644); err != nil {
			t.Fatal(err)
		}
		got, err := NextRevision(path, earlier, filepath.Join(dir, "missing"))
		if err != nil || strconv.FormatUint(got, 10) != c.want {
			t.Fatalf("after %s and %s: revision %d, %v; want %s", c.path, c.earlier, got, err, c.want)
		}
		if data, err := os.ReadFile(path); err != nil || strings.TrimSpace(string(data)) != c.want {
			t.Fatalf("stored %q, %v", data, err)
		}
		if _, err := os.Stat(earlier); !errors.Is(err, fs.ErrNotExist) {
			t.Fatalf("the earlier file survived: %v", err)
		}
	}
	if err := os.WriteFile(earlier, []byte("garbage"), 0o644); err != nil {
		t.Fatal(err)
	}
	if got, err := NextRevision(path, earlier); err == nil {
		t.Fatalf("after garbage: revision %d", got)
	}
	if data, _ := os.ReadFile(path); strings.TrimSpace(string(data)) != "10" {
		t.Fatalf("a failed migration changed path to %q", data)
	}
}

// The marker pack is a resource pack Dragonfly loads that holds exactly the marker. Its version is
// the revision, so a client never takes an older offer from its pack cache; rewriting it leaves
// nothing of the previous one.
func TestWriteMarkerPackHoldsTheMarker(t *testing.T) {
	resources := t.TempDir()
	read := func(s *Server) *resource.Pack {
		t.Helper()
		if err := s.WriteMarkerPack(resources); err != nil {
			t.Fatal(err)
		}
		pack, err := resource.ReadPath(filepath.Join(resources, MarkerPackDir))
		if err != nil {
			t.Fatal(err)
		}
		data, err := pack.ReadFile(MarkerPath)
		if err != nil {
			t.Fatal(err)
		}
		if want, _ := Encode(s.Marker()); string(data) != string(want) {
			t.Fatalf("marker file %s, want %s", data, want)
		}
		return pack
	}
	first, _ := testServer(t, nil)
	pack := read(first)
	if v := pack.Manifest().Header.Version; v[2] != int(first.offer.Revision) {
		t.Fatalf("pack version %v for revision %d", v, first.offer.Revision)
	}
	stale := filepath.Join(resources, MarkerPackDir, "stale.json")
	if err := os.WriteFile(stale, []byte("{}"), 0o644); err != nil {
		t.Fatal(err)
	}
	second, _ := testServer(t, func(cfg *Config) { cfg.Revision++ })
	next := read(second)
	if next.UUID() != pack.UUID() || next.Version() == pack.Version() {
		t.Fatalf("pack %s %s after %s %s", next.UUID(), next.Version(), pack.UUID(), pack.Version())
	}
	if _, err := os.Stat(stale); err == nil {
		t.Fatal("a file of the previous marker pack survived")
	}
	for range 2 {
		if err := RemoveMarkerPack(resources); err != nil {
			t.Fatal(err)
		}
	}
	if _, err := os.Stat(filepath.Join(resources, MarkerPackDir)); err == nil {
		t.Fatal("the marker pack survived RemoveMarkerPack")
	}
}

// TestAudienceMatchesClientURLHost rejects spellings the Rust URL parser would normalize or refuse.
func TestAudienceMatchesClientURLHost(t *testing.T) {
	for _, audience := range []string{
		":19132", "[0:0:0:0:0:0:0:1]:19132", "127.000.000.001:19132", "[::ffff:127.0.0.1]:19132",
		"127.1:19132", "2130706433:19132", "0x7f000001:19132", "example.com/path:19132",
		"user@example.com:19132", "éxample.com:19132", "[fe80::1%en0]:19132",
	} {
		if err := checkAudience(audience); err == nil {
			t.Errorf("accepted noncanonical audience %q", audience)
		}
	}
	for _, audience := range []string{"127.0.0.1:19132", "[::1]:19132", "[2001:db8::1]:19132", "[::ffff:7f00:1]:19132", "localhost:19132", "xn--xample-9ua.com:19132"} {
		if err := checkAudience(audience); err != nil {
			t.Errorf("rejected canonical audience %q: %v", audience, err)
		}
	}
}

// A drawing-only client part needs a nonzero signed GPU reservation before it can draw.
func TestDrawingOnlyBundleReservesGPU(t *testing.T) {
	s, _ := testServer(t, func(cfg *Config) {
		cfg.Bundles[0].Manifest.Permissions = NewPermissions(PermissionWorldDraw, PermissionRenderMaterial)
	})
	offer := s.Offer()
	if offer.Scope.GPUBytes == 0 || offer.Scope.GPUBytes > MaxGPUBytes {
		t.Fatalf("drawing reservation %d is outside the host budget", offer.Scope.GPUBytes)
	}
}

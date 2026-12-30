package cinnabarapi

import (
	"encoding/base64"
	"log/slog"
	"strings"
	"testing"

	"github.com/hashimthearab/rust-mcbe/core/internal/bridgecontract"
)

// testProfileSkin builds a signature-prefixed envelope at a chosen decoded size.
func testProfileSkin(size int) bridgecontract.CinnabarProfileSkin {
	data := make([]byte, size)
	copy(data, "\x89PNG\r\n\x1a\n")
	return bridgecontract.CinnabarProfileSkin{PNGBase64: base64.StdEncoding.EncodeToString(data)}
}

func TestValidProfileSkin(t *testing.T) {
	if !ValidProfileSkin(testProfileSkin(maxProfileSkinBytes)) {
		t.Fatal("rejected a PNG at the byte limit")
	}
	for _, encoded := range []string{"", "bad!", "YQ==", "iVBORw0K\r\nGgo=", "iVBORw0KGgo_", testProfileSkin(maxProfileSkinBytes + 1).PNGBase64, strings.Repeat("A", maxProfileSkinBase64+1)} {
		if ValidProfileSkin(bridgecontract.CinnabarProfileSkin{PNGBase64: encoded}) {
			t.Fatalf("accepted invalid profile skin of length %d", len(encoded))
		}
	}
}

func TestProfileSkinCoalescesAndDeduplicates(t *testing.T) {
	s := &session{skinDirty: make(chan struct{}, 1), visible: true}
	c := &Client{config: testConfig, live: s}
	first, latest := testProfileSkin(8), testProfileSkin(10)
	c.SetProfileSkin(first)
	c.SetProfileSkin(latest)
	c.SetProfileSkin(bridgecontract.CinnabarProfileSkin{})
	receive(t, s.skinDirty)
	if c.profileSkinPayload(s) == nil || s.skinSent != latest {
		t.Fatal("writer missed the last valid update")
	}
	c.SetProfileSkin(latest)
	if len(s.skinDirty) != 0 || c.profileSkinPayload(s) != nil {
		t.Fatal("queued a duplicate image")
	}
	c.SetProfileSkin(first)
	c.config.Visible = false
	if c.profileSkinPayload(s) != nil {
		t.Fatal("pending image escaped after hiding")
	}
}

func TestProfileSkinSurvivesCoalescedVisibilityChanges(t *testing.T) {
	s := &session{skinDirty: make(chan struct{}, 1), dirty: make(chan struct{}, 1), visible: true}
	c := &Client{config: testConfig, configured: true, live: s, logger: slog.New(slog.DiscardHandler)}
	hidden := testConfig
	hidden.Visible = false
	c.Configure(hidden)
	c.SetProfileSkin(testProfileSkin(10))
	c.Configure(testConfig)
	if len(s.skinDirty) != 1 || c.profileSkinPayload(s) == nil {
		t.Fatal("coalesced visibility changes lost the hidden selection")
	}
}

// expectProfileSkin checks the next frame, including its position relative to visibility.
func expectProfileSkin(t *testing.T, s *fakeSession, want bridgecontract.CinnabarProfileSkin) {
	t.Helper()
	var frame profileSkinMessage
	s.receive(t, &frame)
	if frame.Type != typeProfileSkin || frame.CinnabarProfileSkin != want {
		t.Fatalf("unexpected profile skin frame: %+v", frame)
	}
}

func TestProfileSkinOnConnectChangeAndReconnect(t *testing.T) {
	api := newFakeAPI(t)
	client := newTestClient(t, api, nil)
	skin := testProfileSkin(9)
	client.SetProfileSkin(skin)
	client.Configure(testConfig)
	s := receive(t, api.sessions)
	expectProfileSkin(t, s, skin)
	client.SetProfileSkin(skin)
	skin.Slim = true
	client.SetProfileSkin(skin)
	expectProfileSkin(t, s, skin)
	close(s.done)
	expectProfileSkin(t, receive(t, api.sessions), skin)
}

func TestProfileSkinWaitsForVisibility(t *testing.T) {
	api := newFakeAPI(t)
	client := newTestClient(t, api, nil)
	hidden := testConfig
	hidden.Visible = false
	client.SetProfileSkin(testProfileSkin(8))
	client.Configure(hidden)
	s := receive(t, api.sessions)
	skin := testProfileSkin(10)
	client.SetProfileSkin(skin)
	for _, visible := range []bool{true, false, true} {
		config := testConfig
		config.Visible = visible
		client.Configure(config)
		var frame visibilityMessage
		s.receive(t, &frame)
		if frame != (visibilityMessage{Type: typeVisibility, Visible: visible}) {
			t.Fatalf("expected visibility change before skin, got %+v", frame)
		}
		if visible {
			expectProfileSkin(t, s, skin)
		}
	}
}

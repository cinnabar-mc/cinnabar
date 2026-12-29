package cinnabarapi

import (
	"encoding/json"
	"testing"
	"time"
)

func noDelay(int) time.Duration { return time.Millisecond }

// next returns the next frame the server receives, compactly encoded.
func (s *fakeSession) next(t *testing.T) string {
	t.Helper()
	var frame json.RawMessage
	s.receive(t, &frame)
	return string(frame)
}

func startPlay(t *testing.T, config Config) (*fakeAPI, *Client, *fakeSession) {
	t.Helper()
	api := newFakeAPI(t)
	client := New(t.Context(), Options{Base: api.server.URL, Token: api.token, delay: noDelay})
	t.Cleanup(client.Close)
	client.Configure(config)
	return api, client, <-api.sessions
}

func playing(server string, placed bool) Config {
	return Config{ClientVersion: "0.1.18", Channel: "beta", Visible: true, Server: server, Placed: placed}
}

const (
	playIslands = `{"type":"server_play","server":"islands","placed":false}`
	playNothing = `{"type":"server_play","server":null,"placed":false}`
)

// A play is announced once, follows a reconnect and ends with an explicit null.
func TestServerPlayFollowsTheConfiguredServer(t *testing.T) {
	api, client, session := startPlay(t, playing("islands", false))
	if got := session.next(t); got != playIslands {
		t.Fatalf("first play = %s", got)
	}
	client.Configure(playing("islands", true))
	if got := session.next(t); got != `{"type":"server_play","server":"islands","placed":true}` {
		t.Fatalf("placed play = %s", got)
	}
	client.Configure(playing("islands", false))
	session.next(t)
	close(session.done)
	session = <-api.sessions
	if got := session.next(t); got != playIslands {
		t.Fatalf("play after reconnecting = %s", got)
	}
	client.Configure(playing("", false))
	if got := session.next(t); got != playNothing {
		t.Fatalf("ended play = %s", got)
	}
}

// The API drops a play when visibility changes, so hiding sends none and showing sends it again.
func TestHiddenPlayersReportNoServer(t *testing.T) {
	hidden := playing("islands", false)
	hidden.Visible = false
	_, client, session := startPlay(t, hidden)
	client.Configure(playing("islands", false))
	for _, want := range []string{`{"type":"visibility","visible":true}`, playIslands} {
		if got := session.next(t); got != want {
			t.Fatalf("frame = %s, want %s", got, want)
		}
	}
	client.Configure(hidden)
	if got := session.next(t); got != `{"type":"visibility","visible":false}` {
		t.Fatalf("hiding sent %s", got)
	}
	client.Configure(playing("", false))
	if got := session.next(t); got != `{"type":"visibility","visible":true}` {
		t.Fatalf("a hidden player's server was sent: %s", got)
	}
}

// An IP or full host name must never pass for a directory ID, whatever the caller supplies.
func TestAddressesAreNotDirectoryIDs(t *testing.T) {
	for _, server := range []string{"play.example.org", "play.example.org:19132", "192.168.1.20", "::1", "gathering/x", "Islands", "-a"} {
		if playing(server, false).Valid() {
			t.Errorf("%q was accepted as a directory ID", server)
		}
	}
	if !playing("islands-2", true).Valid() || !playing("", false).Valid() {
		t.Error("a directory ID or no server was refused")
	}
}

func TestServersChangedReportsTheRevision(t *testing.T) {
	api := newFakeAPI(t)
	revisions := make(chan uint64, 1)
	client := New(t.Context(), Options{Base: api.server.URL, Token: api.token, delay: noDelay,
		OnServersChanged: func(revision uint64) { revisions <- revision }})
	t.Cleanup(client.Close)
	client.Configure(playing("", false))
	(<-api.sessions).send(t, map[string]any{"type": typeServersChanged, "revision": 7})
	if got := <-revisions; got != 7 {
		t.Fatalf("revision = %d", got)
	}
}

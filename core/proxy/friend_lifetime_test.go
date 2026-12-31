package proxy

import (
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"log/slog"
	"net"
	"net/http"
	"net/http/httptest"
	"net/url"
	"strings"
	"sync"
	"testing"
	"time"

	"github.com/coder/websocket"
	"github.com/coder/websocket/wsjson"
	"github.com/df-mc/go-xsapi/v2"
	"github.com/google/uuid"
	"github.com/hashimthearab/rust-mcbe/core/authcache"
	"github.com/hashimthearab/rust-mcbe/core/internal/bridgecontract"
	"github.com/hashimthearab/rust-mcbe/core/internal/testxbox"
	"github.com/sandertv/gophertunnel/minecraft/p2p"
	"github.com/sandertv/gophertunnel/minecraft/protocol/login"
	"github.com/sandertv/gophertunnel/minecraft/realms"
	"github.com/sandertv/gophertunnel/minecraft/service/gatherings"
)

type friendService struct {
	mu      sync.Mutex
	events  []string
	worlds  []p2p.World
	invites []testxbox.Invite
	fail    bool
}

// record stores lifecycle events in service-observed order.
func (s *friendService) record(event string) {
	s.mu.Lock()
	defer s.mu.Unlock()
	s.events = append(s.events, event)
}

// observed returns a stable copy of the service lifecycle.
func (s *friendService) observed() []string {
	s.mu.Lock()
	defer s.mu.Unlock()
	return append([]string(nil), s.events...)
}

// ServeHTTP implements the bounded listing, join, leave, and RTA fixture.
func (s *friendService) ServeHTTP(w http.ResponseWriter, r *http.Request) {
	if strings.EqualFold(r.Header.Get("Upgrade"), "websocket") {
		s.serveRTA(w, r)
		return
	}
	switch {
	case strings.HasPrefix(r.URL.Path, "/users/me/people/friends"):
		_, _ = io.WriteString(w, `{"people":[{"xuid":"456","gamertag":"Player"}]}`)
	case r.URL.Path == "/handles/query":
		if s.fail {
			http.Error(w, "fixture failed", http.StatusBadRequest)
			return
		}
		testxbox.Activities(w, "456", s.worlds...)
	case r.URL.Path == "/users/123/inbox":
		testxbox.Inbox(w, r, s.invites)
	case s.fail && strings.HasPrefix(r.URL.Path, "/handles/"):
		http.Error(w, "fixture failed", http.StatusNotFound)
	case r.URL.Path == "/handles" && r.Method == http.MethodPost:
		w.WriteHeader(http.StatusCreated)
	case r.Method == http.MethodPut:
		var body struct {
			Members map[string]json.RawMessage `json:"members"`
		}
		_ = json.NewDecoder(r.Body).Decode(&body)
		if string(body.Members["me"]) == "null" {
			s.record("leave")
			w.WriteHeader(http.StatusNoContent)
			return
		}
		if strings.HasPrefix(r.URL.Path, "/handles/") {
			s.record("join")
		}
		w.Header().Set("Content-Location", "/serviceconfigs/00000000-0000-0000-0000-000000000001/sessiontemplates/fixture/sessions/fixture")
		w.Header().Set("ETag", `"fixture"`)
		_ = json.NewEncoder(w).Encode(map[string]any{"properties": map[string]any{"custom": s.worlds[0]}, "members": map[string]any{"me": map[string]any{"constants": map[string]any{"system": map[string]string{"xuid": "123"}}}}})
	default:
		http.Error(w, "unexpected fixture request: "+r.URL.Path, http.StatusBadRequest)
	}
}

// serveRTA acknowledges subscription operations and records when they stop.
func (s *friendService) serveRTA(w http.ResponseWriter, r *http.Request) {
	conn, err := websocket.Accept(w, r, &websocket.AcceptOptions{Subprotocols: []string{"rta.xboxlive.com"}})
	if err != nil {
		return
	}
	defer conn.CloseNow()
	for {
		var request []json.RawMessage
		if wsjson.Read(r.Context(), conn, &request) != nil {
			return
		}
		var operation, sequence int
		_ = json.Unmarshal(request[0], &operation)
		_ = json.Unmarshal(request[1], &sequence)
		response := []any{operation, sequence, 0}
		if operation == 1 {
			s.record("subscribe")
			response = append(response, 1, map[string]string{"ConnectionId": uuid.NewString()})
		} else {
			s.record("unsubscribe")
		}
		if wsjson.Write(r.Context(), conn, response) != nil {
			return
		}
	}
}

// friendTargets opens one Xbox client and checks that the resolver releases it.
func friendTargets(t *testing.T, fixture *friendService) targetServices {
	t.Helper()
	xbl := testxbox.New(t, fixture)
	t.Cleanup(func() {
		request, _ := http.NewRequest(http.MethodGet, "https://sessiondirectory.xboxlive.com/closed", nil)
		if _, err := xbl.HTTPClient().Do(request); !errors.Is(err, net.ErrClosed) {
			t.Errorf("Xbox client still open: %v", err)
		}
	})
	return targetServices{xbox: func(context.Context, *authcache.Account) (*xsapi.Client, error) { return xbl, nil }}
}

func TestFriendTargetRetainsXboxUntilAfterLeaving(t *testing.T) {
	for _, fail := range []bool{false, true} {
		t.Run(fmt.Sprint(fail), func(t *testing.T) {
			peer := testxbox.Peer()
			service := &friendService{fail: fail, worlds: []p2p.World{peer}}
			ctx, cancel := context.WithTimeout(t.Context(), 5*time.Second)
			defer cancel()
			target, err := friendTargets(t, service).resolveFriendTarget(ctx, "friend_xuid/456", nil, slog.New(slog.DiscardHandler), nil, nil)
			if fail {
				if err == nil {
					t.Fatal("failed listing returned a target")
				}
			} else {
				if err != nil {
					t.Fatal(err)
				}
				var data login.ClientData
				target.clientData(&data)
				if data.Nonce != "fixture-nonce" || target.address != peer.SupportedConnections[0].Address() {
					t.Errorf("wrong login nonce %q or address %q", data.Nonce, target.address)
				}
				if target.friendDestination != bridgecontract.FriendDestinationWorld {
					t.Errorf("friend destination = %q", target.friendDestination)
				}
				if got := fmt.Sprint(service.observed()); got != "[subscribe join]" {
					t.Fatalf("resolved lifecycle = %s", got)
				}
				if err := target.close(); err != nil {
					t.Fatal(err)
				}
				if got := fmt.Sprint(service.observed()); got != "[subscribe join leave unsubscribe]" {
					t.Fatalf("closed lifecycle = %s", got)
				}
			}
		})
	}
}

func TestFriendRealmUsesMemberXUIDAndPreservesRealmErrors(t *testing.T) {
	for _, status := range []int{http.StatusOK, http.StatusForbidden} {
		t.Run(http.StatusText(status), func(t *testing.T) {
			realm := p2p.World{
				OwnerID: "789", HostName: "Owner", RealmID: 42, WorldName: "Realm",
				MemberCount: 2, BroadcastSetting: p2p.BroadcastSettingFriendsOfFriends,
			}
			experience := p2p.World{ExperienceID: uuid.New(), ExperienceWorldID: uuid.New(), FriendID: "playfab"}
			fixture := &friendService{worlds: []p2p.World{testxbox.Peer(), experience, realm}}
			server := httptest.NewTLSServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
				fixture.record(r.Method + " " + r.URL.Path)
				w.WriteHeader(status)
				_, _ = io.WriteString(w, `{"networkProtocol":"NETHERNET_JSONRPC","address":"121"}`)
			}))
			defer server.Close()
			services := friendTargets(t, fixture)
			services.realms = func(context.Context, *authcache.Account) (*realms.Client, error) {
				return (&realms.Environment{ServiceURI: server.URL}).NewClient(testxbox.Tokens{}, server.Client())
			}
			var stage ConnectStage
			ctx := withConnectProgress(t.Context(), func(p ConnectProgress) { stage = p.Stage })
			target, err := services.resolveFriendTarget(ctx, "friend_xuid/456", nil, slog.Default(), nil, nil)
			if stage != ConnectStageRealm || fmt.Sprint(fixture.observed()) != "[POST /worlds/42/join]" {
				t.Fatalf("stage = %q, requests = %v, err = %v", stage, fixture.observed(), err)
			}
			if status == http.StatusForbidden {
				var realmErr *realmJoinError
				if target != nil || !errors.As(err, &realmErr) || !errors.Is(err, realms.ErrPlayerNotInRealm) {
					t.Fatalf("Realm refusal = %v, target = %+v", err, target)
				}
				return
			}
			if err != nil || !target.realm || target.friendDestination != bridgecontract.FriendDestinationRealm || target.address != "121" || target.xbox != nil || target.friend != nil {
				t.Fatalf("Realm target = %+v, err = %v", target, err)
			}
		})
	}
}

func TestFriendExperienceUsesTheAdvertisedDestination(t *testing.T) {
	const (
		worldJoin      = "POST /api/v2.0/join/world/client"
		friendJoin     = worldJoin + "?friendId=playfab"
		experienceJoin = "POST /api/v2.0/join/experience"
		jsonRPC        = `{"result":{"networkProtocol":"NETHERNET_JSONRPC","netherNetId":"888"}}`
	)
	experience := p2p.World{ExperienceID: uuid.New(), ExperienceWorldID: uuid.New(), FriendID: " playfab "}
	noFriend, noWorld, idOnly := experience, experience, experience
	noFriend.FriendID = ""
	noWorld.ExperienceWorldID = uuid.Nil
	idOnly.FriendID, idOnly.ExperienceWorldID = "", uuid.Nil
	for _, tt := range []struct {
		name                       string
		activity                   p2p.World
		request, response, address string
	}{
		{"HTTP", experience, friendJoin, `{"result":{"networkProtocol":"NETHERNET","ipV4Address":"localhost","port":19132,"netherNetId":"777"}}`, "localhost:19132"},
		{"JSON-RPC", experience, friendJoin, jsonRPC, "888"},
		{"no friend ID", noFriend, worldJoin, jsonRPC, "888"},
		{"no world ID", noWorld, experienceJoin, jsonRPC, "888"},
		{"experience only", idOnly, experienceJoin, jsonRPC, "888"},
		{"missing", experience, friendJoin, `{"result":null}`, ""},
		{"missing fallback assignment", idOnly, experienceJoin, `{"result":null}`, ""},
		{"invalid ID", experience, friendJoin, `{"result":{"networkProtocol":"NETHERNET_JSONRPC","netherNetId":"bad"}}`, ""},
		{"missing port", experience, friendJoin, `{"result":{"networkProtocol":"NETHERNET","ipV4Address":"localhost"}}`, ""},
		{"unsupported", experience, friendJoin, `{"result":{"networkProtocol":"DEFAULT"}}`, ""},
	} {
		t.Run(tt.name, func(t *testing.T) {
			fixture := &friendService{worlds: []p2p.World{testxbox.Peer(), tt.activity}}
			server := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
				fixture.record(r.Method + " " + r.URL.RequestURI())
				var body struct{ ExperienceID, WorldID uuid.UUID }
				if err := json.NewDecoder(r.Body).Decode(&body); err != nil || body.ExperienceID != tt.activity.ExperienceID ||
					body.WorldID != tt.activity.ExperienceWorldID {
					t.Errorf("join = %s %+v, err = %v", r.URL, body, err)
				}
				_, _ = io.WriteString(w, tt.response)
			}))
			defer server.Close()
			services := friendTargets(t, fixture)
			services.gatherings = func(context.Context, *authcache.Account) (*gatherings.Client, error) {
				u, _ := url.Parse(server.URL)
				return (&gatherings.Environment{ServiceURI: u, HTTPClient: server.Client()}).New(testxbox.Tokens{}), nil
			}
			trust, relay := new(denyingTrust), new(joinRelay)
			target, err := services.resolveFriendTarget(t.Context(), "friend_xuid/456", nil, slog.Default(), trust, relay)
			if got := fmt.Sprint(fixture.observed()); got != "["+tt.request+"]" {
				t.Fatalf("join requests = %s, err = %v", got, err)
			}
			if tt.address == "" {
				if err == nil || target != nil {
					t.Fatalf("invalid assignment returned %+v, err = %v", target, err)
				}
				return
			}
			if err != nil || target.friendDestination != bridgecontract.FriendDestinationExperience || target.address != tt.address || target.realm || target.friend != nil || target.xbox != nil {
				t.Fatalf("experience target = %+v, err = %v", target, err)
			}
			if tt.name == "HTTP" {
				network, ok := target.network.(addressedServerNetwork)
				if !ok || network.ServerTrust != trust || network.relay != relay {
					t.Fatalf("HTTP assignment lost trust or relay: %+v", target.network)
				}
			} else if _, ok := target.network.(scopedNetherNetNetwork); !ok {
				t.Fatalf("JSON-RPC network = %T", target.network)
			}
		})
	}
}

// Rechecking a stale card must not join a hidden world or a different host.
func TestFriendTargetRequiresAStillListedWorld(t *testing.T) {
	peer := testxbox.Peer()
	invite, empty, other, invalid, stranger := peer, peer, peer, peer, peer
	invite.BroadcastSetting = p2p.BroadcastSettingInviteOnly
	empty.MemberCount = 0
	other.OwnerID, other.BroadcastSetting = "999", p2p.BroadcastSettingFriendsOfFriends
	invalid.SupportedConnections = nil
	stranger.OwnerID = "789"
	fixture := &friendService{worlds: []p2p.World{invite, empty, other, invalid, stranger}}
	for _, xuid := range []string{"456", "789"} {
		t.Run(xuid, func(t *testing.T) {
			target, err := friendTargets(t, fixture).resolveFriendTarget(t.Context(), friendTargetPrefix+xuid, nil, slog.Default(), nil, nil)
			if err == nil || !strings.Contains(err.Error(), "no longer joinable") || target != nil || len(fixture.observed()) != 0 {
				t.Fatalf("target = %+v, err = %v, events = %v", target, err, fixture.observed())
			}
		})
	}
}

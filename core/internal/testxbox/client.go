// Package testxbox routes synthetic Xbox sessions to a local service.
package testxbox

import (
	"context"
	"crypto/ecdsa"
	"crypto/elliptic"
	"crypto/rand"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"log/slog"
	"net/http"
	"net/http/httptest"
	"net/url"
	"strconv"
	"strings"
	"testing"
	"time"

	"github.com/df-mc/go-xsapi/v2"
	"github.com/df-mc/go-xsapi/v2/xal/xasd"
	"github.com/df-mc/go-xsapi/v2/xal/xasu"
	"github.com/df-mc/go-xsapi/v2/xal/xsts"
	"github.com/google/uuid"
	"github.com/sandertv/gophertunnel/minecraft/p2p"
	"github.com/sandertv/gophertunnel/minecraft/service"
	"golang.org/x/oauth2"
)

// Tokens supplies synthetic credentials for Xbox, Realms and gatherings fixtures.
type Tokens struct{ key *ecdsa.PrivateKey }

// XSTSToken provides a synthetic identity used only by the local service fixture.
func (Tokens) XSTSToken(context.Context, string) (*xsts.Token, error) {
	return &xsts.Token{Token: "fixture", NotAfter: time.Now().Add(time.Hour), DisplayClaims: xsts.DisplayClaims{UserInfo: []xsts.UserInfo{{UserInfo: xasu.UserInfo{UserHash: "fixture"}, XUID: "123"}}}}, nil
}

// DeviceToken refuses any unexpected authentication request.
func (Tokens) DeviceToken(context.Context) (*xasd.Token, error) {
	return nil, errors.New("unexpected device authentication")
}

// ProofKey signs fixture NSAL requests without using account credentials.
func (s Tokens) ProofKey() *ecdsa.PrivateKey { return s.key }

// Token refuses OAuth login so the Realms fixture uses XSTS.
func (Tokens) Token() (*oauth2.Token, error) { return nil, io.EOF }

// ServiceToken authorizes local gatherings requests.
func (Tokens) ServiceToken(context.Context) (*service.Token, error) {
	return &service.Token{AuthorizationHeader: "fixture"}, nil
}

type localTransport struct{ local *url.URL }

// RoundTrip routes all Xbox HTTP and RTA traffic into the local fixture.
func (s localTransport) RoundTrip(req *http.Request) (*http.Response, error) {
	clone := req.Clone(req.Context())
	clone.URL.Scheme, clone.URL.Host = s.local.Scheme, s.local.Host
	return http.DefaultTransport.RoundTrip(clone)
}

// New returns an Xbox client whose requests and subscriptions stay on the test server.
func New(t *testing.T, handler http.Handler) *xsapi.Client {
	t.Helper()
	server := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		w.Header().Set("Content-Type", "application/json")
		if strings.Contains(r.URL.Path, "/titles/") {
			_, _ = io.WriteString(w, `{"EndPoints":[{"Protocol":"https","Host":"*.xboxlive.com","HostType":"wildcard","RelyingParty":"http://xboxlive.com","TokenType":"JWT"}]}`)
			return
		}
		handler.ServeHTTP(w, r)
	}))
	t.Cleanup(server.Close)
	local, _ := url.Parse(server.URL)
	key, err := ecdsa.GenerateKey(elliptic.P256(), rand.Reader)
	if err != nil {
		t.Fatal(err)
	}
	client, err := (xsapi.ClientConfig{
		RTAMode: xsapi.RTALazy, HTTPClient: &http.Client{Transport: localTransport{local: local}}, Logger: slog.New(slog.DiscardHandler),
	}).New(t.Context(), Tokens{key: key})
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { _ = client.Close() })
	return client
}

// Activities serves open multiplayer handles for a member who may differ from the host.
func Activities(w http.ResponseWriter, owner string, worlds ...p2p.World) {
	var handles []map[string]any
	for _, world := range worlds {
		handles = append(handles, map[string]any{
			"id": uuid.New(), "ownerXuid": owner, "relatedInfo": map[string]bool{"closed": false}, "customProperties": world,
		})
	}
	_ = json.NewEncoder(w).Encode(map[string]any{"results": handles})
}

// Invite is one game invite in a served notification inbox.
type Invite struct {
	Handle       uuid.UUID
	Sender       string // XUID, also the suffix of the gamertag
	Title        string
	Sent, Expiry time.Time      // a zero Expiry is left out
	Actor        map[string]any // replaces the actor made from Sender
}

// Inbox serves one notification per group, each holding its invites as separate actions up to the
// request's limit.
func Inbox(w http.ResponseWriter, r *http.Request, groups ...[]Invite) {
	limit, _ := strconv.Atoi(r.URL.Query().Get("maxActions"))
	items := []map[string]any{}
	for i, group := range groups {
		var actions []map[string]any
		kept := group[:min(len(group), limit)]
		for _, invite := range kept {
			launch := map[string]any{"mpsdHandleId": invite.Handle}
			if !invite.Expiry.IsZero() {
				launch["expirationTime"] = invite.Expiry
			}
			actor := invite.Actor
			if actor == nil {
				actor = map[string]any{"Id": invite.Sender, "ClassicGamertag": "Player" + invite.Sender}
			}
			actions = append(actions, map[string]any{
				"ActionId": uuid.New(), "ActionTime": invite.Sent, "LaunchInfo": launch, "Actor": actor,
			})
		}
		items = append(items, map[string]any{
			"SubscriptionCategory": "Microsoft.Xbox.Multiplayer", "SubscriptionType": "GameInvites",
			"SubscriptionId": fmt.Sprint("group-", i), "Actions": actions, "OtherActionCount": len(group) - len(kept),
			"NotificationOptions": map[string]any{"Location": map[string]any{"Id": group[0].Title}},
		})
	}
	_ = json.NewEncoder(w).Encode(map[string]any{"items": items})
}

// Peer includes the connection and nonce returned when the host accepts the join.
func Peer() p2p.World {
	return p2p.World{
		OwnerID: "456", HostName: "Player", WorldName: "Local", MemberCount: 1, BroadcastSetting: p2p.BroadcastSettingFriendsOnly,
		TransportLayer: p2p.TransportLayerNetherNet, Joinability: p2p.JoinabilityFriends,
		Nonces:               map[string]string{"123": "fixture-nonce"},
		SupportedConnections: []p2p.Connection{{Type: p2p.ConnectionTypeSignalingOverJSONRPC, PlayerMessagingID: uuid.New(), NetherNetID: "777"}},
	}
}

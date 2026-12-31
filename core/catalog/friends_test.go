package catalog

import (
	"io"
	"math"
	"net/http"
	"strings"
	"testing"

	"github.com/df-mc/go-xsapi/v2"
	"github.com/google/uuid"
	"github.com/hashimthearab/rust-mcbe/core/internal/bridgecontract"
	"github.com/hashimthearab/rust-mcbe/core/internal/testxbox"
	"github.com/sandertv/gophertunnel/minecraft/p2p"
)

// activityClient serves the friend list separately from the host's world properties.
func activityClient(t *testing.T, people string, worlds ...p2p.World) *xsapi.Client {
	t.Helper()
	return testxbox.New(t, http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		switch {
		case r.URL.Path == "/handles/query":
			testxbox.Activities(w, "456", worlds...)
		case strings.HasPrefix(r.URL.Path, "/users/me/people/friends"):
			_, _ = io.WriteString(w, people)
		default:
			t.Errorf("unexpected Xbox request %s", r.URL.Path)
		}
	}))
}

func TestFriendCardsPreferRealmThenExperienceThenPeer(t *testing.T) {
	const people = `{"people":[{"xuid":"456","gamertag":"Player","displayName":"Other"}]}`
	peer := testxbox.Peer()
	experience := p2p.World{WorldName: "Adventure", ExperienceID: uuid.New(), ExperienceWorldID: uuid.New(), FriendID: "playfab"}
	realm := p2p.World{
		OwnerID: "789", HostName: "Owner", WorldName: "Realm", RealmID: 42, MemberCount: 2, MaxMemberCount: 10,
		BroadcastSetting: p2p.BroadcastSettingFriendsOfFriends,
	}
	for _, tt := range []struct {
		want        p2p.World
		destination string
		worlds      []p2p.World
	}{
		{realm, bridgecontract.FriendDestinationRealm, []p2p.World{peer, experience, realm}},
		{realm, bridgecontract.FriendDestinationRealm, []p2p.World{realm, experience, peer}},
		{experience, bridgecontract.FriendDestinationExperience, []p2p.World{peer, experience}},
		{peer, bridgecontract.FriendDestinationWorld, []p2p.World{peer}},
	} {
		t.Run(tt.want.WorldName, func(t *testing.T) {
			cards, err := fetchFriends(t.Context(), activityClient(t, people, tt.worlds...))
			if err != nil || len(cards) != 1 {
				t.Fatalf("cards = %+v, error = %v", cards, err)
			}
			card := cards[0]
			if card.XUID != "456" || card.Gamertag != "Player" || card.WorldName != tt.want.WorldName ||
				card.Destination != tt.destination || card.Members != tt.want.MemberCount || card.MaxMembers != tt.want.MaxMemberCount || card.HandleID == "" {
				t.Fatalf("wrong friend card %+v", card)
			}
			var address string
			if tt.want.WorldName == peer.WorldName {
				address = peer.SupportedConnections[0].Address()
			}
			if card.Address != address {
				t.Fatalf("address = %q, want %q", card.Address, address)
			}
		})
	}
}

func TestFriendExperienceCardsUseAvailableDetails(t *testing.T) {
	for _, tt := range []struct {
		name                  string
		worldID               uuid.UUID
		friendID, title, want string
	}{
		{"named world", uuid.New(), "playfab", " Adventure ", "Adventure"},
		{"empty title", uuid.New(), "playfab", "", "Featured Experience"},
		{"no friend ID", uuid.New(), "", "Adventure", "Adventure"},
		{"no world ID", uuid.Nil, "playfab", "Adventure", "Adventure"},
		{"experience only", uuid.Nil, "", "  ", "Featured Experience"},
	} {
		t.Run(tt.name, func(t *testing.T) {
			world := p2p.World{WorldName: tt.title, ExperienceID: uuid.New(), ExperienceWorldID: tt.worldID, FriendID: tt.friendID}
			xbl := activityClient(t, `{"people":[{"xuid":"456","displayName":"Player"}]}`, testxbox.Peer(), world)
			cards, err := fetchFriends(t.Context(), xbl)
			if err != nil || len(cards) != 1 || cards[0].WorldName != tt.want || cards[0].Gamertag != "Player" || cards[0].Address != "" {
				t.Fatalf("cards = %+v, error = %v", cards, err)
			}
		})
	}
}

func TestFriendsOnlyChecksHostInsteadOfActivityMember(t *testing.T) {
	world := testxbox.Peer()
	world.OwnerID = "789"
	for _, tt := range []struct {
		name, people string
		broadcast    p2p.BroadcastSetting
		want         int
	}{
		{"stranger", `{"people":[{"xuid":"456"}]}`, p2p.BroadcastSettingFriendsOnly, 0},
		{"friend without tag", `{"people":[{"xuid":"789"}]}`, p2p.BroadcastSettingFriendsOnly, 1},
		{"social unavailable", "invalid", p2p.BroadcastSettingFriendsOnly, 0},
		{"open during outage", "invalid", p2p.BroadcastSettingFriendsOfFriends, 1},
	} {
		t.Run(tt.name, func(t *testing.T) {
			world.BroadcastSetting = tt.broadcast
			cards, err := fetchFriends(t.Context(), activityClient(t, tt.people, world))
			if err != nil || len(cards) != tt.want {
				t.Fatalf("cards = %+v, error = %v", cards, err)
			}
		})
	}
}

func TestRealmCardFallsBackToHostWithoutAnActivityOwner(t *testing.T) {
	world := p2p.World{
		OwnerID: "456", HostName: "Host", WorldName: "Realm", RealmID: math.MaxInt32, MemberCount: 1,
		BroadcastSetting: p2p.BroadcastSettingFriendsOfFriends,
	}
	dest, ok := friendDestination(&world, "123", nil)
	if !ok || dest.Kind != FriendRealm || dest.Card.XUID != "456" || dest.Card.Gamertag != "Host" {
		t.Fatalf("Realm destination = %+v, listed = %v", dest, ok)
	}
}

func TestFriendCardsExcludeTheSignedInMember(t *testing.T) {
	realm := testxbox.Peer()
	realm.RealmID, realm.BroadcastSetting = 42, p2p.BroadcastSettingFriendsOfFriends
	experience := p2p.World{OwnerID: "456", ExperienceID: uuid.New(), ExperienceWorldID: uuid.New(), FriendID: "playfab"}
	client := testxbox.New(t, http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		if r.URL.Path == "/handles/query" {
			testxbox.Activities(w, "123", realm, experience)
			return
		}
		_, _ = io.WriteString(w, `{"people":[]}`)
	}))
	if cards, err := fetchFriends(t.Context(), client); err != nil || len(cards) != 0 {
		t.Fatalf("own activity listed: %+v, error = %v", cards, err)
	}
}

// A missing experience ID must not fall through to the host's P2P connection.
func TestFriendCardsSkipUnjoinableActivitiesBeforeAValidWorld(t *testing.T) {
	peer := testxbox.Peer()
	peer.BroadcastSetting = p2p.BroadcastSettingFriendsOfFriends
	negative, oversized, noExperience := peer, peer, peer
	negative.RealmID, oversized.RealmID = -1, math.MaxInt32+1
	noExperience.ExperienceWorldID, noExperience.FriendID = uuid.New(), "playfab"
	blank, empty, invite, invalid := peer, peer, peer, peer
	blank.RealmID, blank.WorldName = 7, " "
	empty.RealmID, empty.MemberCount = 7, 0
	invite.BroadcastSetting = p2p.BroadcastSettingInviteOnly
	invalid.SupportedConnections = nil
	peer.WorldName = "First"
	second := peer
	second.WorldName = "Second"
	xbl := activityClient(t, `{"people":[]}`, negative, oversized, noExperience, blank, empty, invite, invalid, peer, second)
	cards, err := fetchFriends(t.Context(), xbl)
	if err != nil || len(cards) != 1 || cards[0].WorldName != peer.WorldName || cards[0].Address != peer.SupportedConnections[0].Address() {
		t.Fatalf("cards = %+v, error = %v", cards, err)
	}
}

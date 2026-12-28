package control

import (
	"context"
	"encoding/json"
	"testing"
)

type linkFixture struct {
	fakeCinnabarAPI
	sent   chan string
	signIn chan context.Context
}

// LinkWebsite records which account and code reached the game connection.
func (api *linkFixture) LinkWebsite(signIn context.Context, xuid, code string) string {
	api.sent <- xuid + ":" + code
	if api.signIn != nil {
		api.signIn <- signIn
	}
	return "linked"
}

func TestWebsiteLinkRequiresCurrentXboxAccount(t *testing.T) {
	api := &linkFixture{sent: make(chan string, 2)}
	dir, server := startCinnabarControl(t, api)
	request := []byte(`{"jsonrpc":"2.0","id":1,"method":"cinnabar_link.v1","params":{"xuid":"11","code":"ABCD-EFGH"}}`)
	for _, xuid := range []string{"22", "11"} {
		server.store.SetAuth(AuthV1{State: AuthSignedIn, XUID: xuid})
		var reply struct{ Result struct{ Status string } }
		if err := json.Unmarshal(exchange(t, dir, request), &reply); err != nil {
			t.Fatal(err)
		}
		if xuid == "22" && len(api.sent) != 0 {
			t.Fatal("sent to another account")
		}
		if xuid == "11" && (reply.Result.Status != "linked" || len(api.sent) != 1 || <-api.sent != "11:ABCD-EFGH") {
			t.Fatal("website link did not reach the signed-in account")
		}
	}
}

func TestWebsiteLinkRPCTracksSignInLifetime(t *testing.T) {
	api := &linkFixture{sent: make(chan string, 1), signIn: make(chan context.Context, 1)}
	dir, server := startCinnabarControl(t, api)
	request := []byte(`{"jsonrpc":"2.0","id":1,"method":"cinnabar_link.v1","params":{"xuid":"11","code":"ABCD-EFGH"}}`)
	signedIn := AuthV1{State: AuthSignedIn, XUID: "11"}
	var previous context.Context
	for _, withdrawal := range []AuthV1{
		{State: AuthFailed},
		{State: AuthSignedIn, XUID: "22"},
		{State: AuthSignedOut},
	} {
		server.store.SetAuth(signedIn)
		exchange(t, dir, request)
		select {
		case current := <-api.signIn:
			<-api.sent
			signedIn.Gamertag = "Steve"
			server.store.SetAuth(signedIn)
			if current.Err() != nil || (previous != nil && previous.Err() == nil) {
				t.Fatal("authorization did not follow the sign-in lifetime")
			}
			server.store.SetAuth(withdrawal)
			if current.Err() != context.Canceled {
				t.Fatal("withdrawing the signed-in account left the link authorized")
			}
			previous = current
		default:
			t.Fatal("website link did not reach the signed-in account")
		}
	}
}

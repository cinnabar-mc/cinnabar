package control

import (
	"encoding/json"
	"testing"
)

type linkFixture struct {
	fakeCinnabarAPI
	sent chan string
}

// LinkWebsite records which account and code reached the game connection.
func (api *linkFixture) LinkWebsite(xuid, code string) string {
	api.sent <- xuid + ":" + code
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

package control

import (
	"context"
	"crypto/aes"
	"crypto/cipher"
	"encoding/base64"
	"encoding/binary"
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
	dir, server := startLinkControl(t, api)
	for i, xuid := range []string{"22", "11"} {
		server.store.SetAuth(AuthV1{State: AuthSignedIn, XUID: xuid})
		status := sendLink(t, dir, uint64(i+1))
		if xuid == "22" && len(api.sent) != 0 {
			t.Fatal("sent to another account")
		}
		if xuid == "11" && (status != "linked" || len(api.sent) != 1 || <-api.sent != "11:ABCD-EFGH") {
			t.Fatal("website link did not reach the signed-in account")
		}
	}
}

func TestWebsiteLinkRPCTracksSignInLifetime(t *testing.T) {
	api := &linkFixture{sent: make(chan string, 1), signIn: make(chan context.Context, 1)}
	dir, server := startLinkControl(t, api)
	signedIn := AuthV1{State: AuthSignedIn, XUID: "11"}
	var previous context.Context
	for i, withdrawal := range []AuthV1{
		{State: AuthFailed},
		{State: AuthSignedIn, XUID: "22"},
		{State: AuthSignedOut},
	} {
		server.store.SetAuth(signedIn)
		sendLink(t, dir, uint64(i+1))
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

const testLinkKey = "0123456789abcdef0123456789abcdef"

// Exercise the Windows link envelope even when the fixture runs on Unix.
func startLinkControl(t *testing.T, api CinnabarAPI) (string, *Server) {
	t.Helper()
	t.Setenv("CINNABAR_LAUNCHER_LINK_KEY", base64.StdEncoding.EncodeToString([]byte(testLinkKey)))
	return startCinnabarControl(t, api)
}

// sendLink authenticates the answer under this request's sequence and direction.
func sendLink(t *testing.T, dir string, seq uint64) string {
	t.Helper()
	block, err := aes.NewCipher([]byte(testLinkKey))
	if err != nil {
		t.Fatal(err)
	}
	a, err := cipher.NewGCM(block)
	if err != nil {
		t.Fatal(err)
	}
	nonce := make([]byte, 12)
	binary.BigEndian.PutUint64(nonce[4:], seq)
	body := a.Seal(nil, nonce, []byte(`{"code":"ABCD-EFGH","xuid":"11"}`), nil)
	request, err := json.Marshal(map[string]any{"jsonrpc": "2.0", "id": 1, "method": "cinnabar_link.v1", "params": map[string]any{"seq": seq, "sealed": body}})
	if err != nil {
		t.Fatal(err)
	}
	var reply struct{ Result struct{ Sealed []byte } }
	if err := json.Unmarshal(exchange(t, dir, request), &reply); err != nil {
		t.Fatal(err)
	}
	nonce[0] = 1
	status, err := a.Open(nil, nonce, reply.Result.Sealed, nil)
	if err != nil {
		t.Fatal(err)
	}
	if rpcError(t, exchange(t, dir, request)) == nil {
		t.Fatal("repeated link accepted")
	}
	return string(status)
}

func TestWebsiteLinkRequiresLauncherProof(t *testing.T) {
	api := &linkFixture{sent: make(chan string, 3)}
	dir, server := startLinkControl(t, api)
	server.store.SetAuth(AuthV1{State: AuthSignedIn, XUID: "11"})
	for _, params := range []string{`{"xuid":"11","code":"ABCD-EFGH"}`, `{"seq":42,"sealed":"AA=="}`} {
		request := []byte(`{"jsonrpc":"2.0","id":1,"method":"cinnabar_link.v1","params":` + params + `}`)
		exchange(t, dir, request)
		if len(api.sent) != 0 {
			t.Fatal("link sent without launcher authorization")
		}
	}
	if sendLink(t, dir, 1) != "linked" || len(api.sent) != 1 {
		t.Fatal("invalid request advanced the link sequence")
	}
}

func TestWebsiteLinkFailsClosedWithoutKey(t *testing.T) {
	t.Setenv("CINNABAR_LAUNCHER_LINK_KEY", "")
	server := Server{links: takeLinkChannel()}
	if _, _, ok := server.openLink([]byte(`{"xuid":"11","code":"ABCD-EFGH"}`)); ok {
		t.Fatal("missing launcher key accepted")
	}
}

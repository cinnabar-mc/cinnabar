package cinnabarapi

import (
	"context"
	"strings"
	"testing"

	"github.com/hashimthearab/rust-mcbe/core/internal/testwait"
)

func TestWebsiteLinkUsesOnlyTheVerifiedSocketAndWaitsForConfirmation(t *testing.T) {
	api := newFakeAPI(t)
	client := newTestClient(t, api, nil)
	client.Configure(testConfig)
	peer := receive(t, api.sessions)
	const xuid = "2535400000000001"
	testwait.Eventually(t, testwait.DefaultTimeout, "authenticated socket", func() bool { return client.MarketplaceLibrary().XUID == xuid })
	const code = "ABCD-EFGH"
	if client.LinkWebsite(t.Context(), "11", code) != "unavailable" || client.LinkWebsite(t.Context(), xuid, "?") != "invalid" {
		t.Fatal("accepted a mismatched identity or malformed code")
	}
	for _, status := range []string{"invalid", "expired", "already_linked", "rate_limited", "linked"} {
		done := make(chan string, 1)
		go func() { done <- client.LinkWebsite(t.Context(), xuid, code) }()
		var request map[string]any
		peer.receive(t, &request)
		validate(t, "ClientMessage", request)
		if len(request) != 2 || request["type"] != "account_link" || request["code"] != code {
			t.Fatal("unexpected request fields")
		}
		if client.LinkWebsite(t.Context(), xuid, code) != "unavailable" {
			t.Fatal("overlapping request accepted")
		}
		result := map[string]any{"type": "account_link_result", "ok": status == "linked"}
		if status == "linked" {
			result["account"] = map[string]any{"username": nil}
		} else {
			result["error"] = status
		}
		validate(t, "ServerMessage", result)
		peer.send(t, result)
		if got := receive(t, done); got != status {
			t.Fatalf("got %s, want %s", got, status)
		}
	}
}

func TestWebsiteLinkRejectsMalformedCodeBeforeQueueing(t *testing.T) {
	api := newFakeAPI(t)
	client := newTestClient(t, api, nil)
	client.Configure(testConfig)
	receive(t, api.sessions)
	const xuid = "2535400000000001"
	testwait.Eventually(t, testwait.DefaultTimeout, "authenticated socket", func() bool { return client.MarketplaceLibrary().XUID == xuid })

	for _, code := range []string{"？", "ABCD-EFG？", "ＡBCD-EFGH", "ABCD\u0085EFGH", "ab-c\u2003d"} {
		done := make(chan string, 1)
		go func() { done <- client.LinkWebsite(t.Context(), xuid, code) }()
		testwait.Eventually(t, testwait.DefaultTimeout, "malformed code rejected locally", func() bool {
			select {
			case status := <-done:
				if status != "invalid" {
					t.Fatalf("code %q returned %s, want invalid", code, status)
				}
				return true
			default:
			}
			client.mu.Lock()
			defer client.mu.Unlock()
			if client.live.linkReply != nil {
				t.Fatalf("malformed code %q queued on the server socket", code)
			}
			return false
		})
	}
}

func TestWebsiteLinkAcceptsServerCodeSeparators(t *testing.T) {
	api := newFakeAPI(t)
	client := newTestClient(t, api, nil)
	client.Configure(testConfig)
	peer := receive(t, api.sessions)
	const xuid = "2535400000000001"
	testwait.Eventually(t, testwait.DefaultTimeout, "authenticated socket", func() bool { return client.MarketplaceLibrary().XUID == xuid })
	const plain = "abcdefgh"
	boundary := strings.Repeat("\u2003", maxLinkCodeChars-len(plain)) + plain
	overlong := " " + boundary
	schema := compileDefinition(t, "AccountLink")
	if schema.Validate(map[string]any{"type": "account_link", "code": overlong}) == nil {
		t.Fatal("local code length limit is below the pinned schema limit")
	}
	if client.LinkWebsite(t.Context(), xuid, overlong) != "invalid" {
		t.Fatal("client accepted a code over the pinned schema limit")
	}
	for _, code := range []string{
		"a b-cd -- e f g-h", "a\u00a0b c\u2003d-e f\tg h", "abcd-e\u017fgh",
		"\ufeffabcd\u2028-\u00dfgh", boundary,
	} {
		done := make(chan string, 1)
		go func() { done <- client.LinkWebsite(t.Context(), xuid, code) }()
		testwait.Eventually(t, testwait.DefaultTimeout, "queued website link", func() bool {
			select {
			case status := <-done:
				t.Fatalf("client rejected %q before the server answered: %s", code, status)
			default:
			}
			client.mu.Lock()
			defer client.mu.Unlock()
			return client.live.linkReply != nil
		})
		var request map[string]any
		peer.receive(t, &request)
		validate(t, "ClientMessage", request)
		if len(request) != 2 || request["type"] != "account_link" || request["code"] != code {
			t.Fatal("unexpected request fields")
		}
		peer.send(t, map[string]any{"type": "account_link_result", "ok": true, "account": map[string]any{"username": nil}})
		if status := receive(t, done); status != "linked" {
			t.Fatalf("got %s, want linked", status)
		}
	}
}

func TestWebsiteLinkDropsQueuedCodeAfterSignInEnds(t *testing.T) {
	api := newFakeAPI(t)
	client := newTestClient(t, api, nil)
	// Authenticate first and keep the writer stopped until the account has been withdrawn.
	conn, _, err := client.connect(t.Context(), testConfig)
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { _ = conn.CloseNow() })
	peer := receive(t, api.sessions)
	s := &session{
		conn: conn, ownershipXUID: client.ownershipXUID, parameters: client.parameters,
		out: make(chan outgoingFrame, 2), closed: make(chan struct{}),
	}
	t.Cleanup(func() { close(s.closed) })
	client.live = s
	signIn, withdraw := context.WithCancel(t.Context())
	defer withdraw()
	done := make(chan string, 1)
	go func() { done <- client.LinkWebsite(signIn, s.ownershipXUID, "ABCD-EFGH") }()
	testwait.Eventually(t, testwait.DefaultTimeout, "queued website link", func() bool { return len(s.out) == 1 })
	withdraw()

	// A following frame must still use the same authenticated socket.
	s.out <- outgoingFrame{payload: []byte(`{"type":"lookup","id":1,"xuids":["11"],"uuids":[]}`)}
	ctx, stop := context.WithCancel(t.Context())
	exited := make(chan struct{})
	go func() {
		defer close(exited)
		client.write(ctx, stop, s)
	}()
	defer func() {
		stop()
		<-exited
	}()
	var request map[string]any
	peer.receive(t, &request)
	if request["type"] != "lookup" {
		t.Fatalf("writer sent %v after sign-in ended", request["type"])
	}
	if got := receive(t, done); got != "unavailable" {
		t.Fatalf("got %s, want unavailable", got)
	}
}

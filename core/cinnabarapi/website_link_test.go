package cinnabarapi

import (
	"github.com/hashimthearab/rust-mcbe/core/internal/testwait"
	"testing"
)

func TestWebsiteLinkUsesOnlyTheVerifiedSocketAndWaitsForConfirmation(t *testing.T) {
	api := newFakeAPI(t)
	client := newTestClient(t, api, nil)
	client.Configure(testConfig)
	peer := receive(t, api.sessions)
	const xuid = "2535400000000001"
	testwait.Eventually(t, testwait.DefaultTimeout, "authenticated socket", func() bool { return client.MarketplaceLibrary().XUID == xuid })
	const code = "ABCD-EFGH"
	if client.LinkWebsite("11", code) != "unavailable" || client.LinkWebsite(xuid, "?") != "invalid" {
		t.Fatal("accepted a mismatched identity or malformed code")
	}
	for _, status := range []string{"invalid", "expired", "already_linked", "rate_limited", "linked"} {
		done := make(chan string, 1)
		go func() { done <- client.LinkWebsite(xuid, code) }()
		var request map[string]any
		peer.receive(t, &request)
		validate(t, "ClientMessage", request)
		if len(request) != 2 || request["type"] != "account_link" || request["code"] != code {
			t.Fatal("unexpected request fields")
		}
		if client.LinkWebsite(xuid, code) != "unavailable" {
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

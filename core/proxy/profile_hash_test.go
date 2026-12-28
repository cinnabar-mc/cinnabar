package proxy

import (
	"context"
	"encoding/json"
	"errors"
	"log/slog"
	"slices"
	"testing"

	"github.com/hashimthearab/rust-mcbe/core/authcache"
	"github.com/sandertv/gophertunnel/minecraft/protocol/login"
)

// A failed read keeps the explicit empty claim servers require.
func TestClaimProfileHashFillsTheClientsEmptyClaim(t *testing.T) {
	for _, test := range []struct {
		hash string
		err  error
		want string
	}{
		{"persona", nil, "persona"},
		{"", nil, ""},
		{"ignored", errors.New("unavailable"), ""},
	} {
		var data login.ClientData
		if err := json.Unmarshal([]byte(`{"PersonaSkin":false,"ProfileHash":"","SkinId":"skin"}`), &data); err != nil {
			t.Fatal(err)
		}
		read := func(*authcache.Account, context.Context) (string, error) { return test.hash, test.err }
		claimProfileHash(t.Context(), &data, nil, read, slog.New(slog.DiscardHandler))
		encoded, err := json.Marshal(data)
		if err != nil {
			t.Fatal(err)
		}
		var sent map[string]any
		if err := json.Unmarshal(encoded, &sent); err != nil {
			t.Fatal(err)
		}
		if sent["ProfileHash"] != test.want || !slices.IsSorted(data.ClaimOrder) {
			t.Errorf("read %q, %v: sent ProfileHash %v in %v", test.hash, test.err, sent["ProfileHash"], data.ClaimOrder)
		}
	}
}

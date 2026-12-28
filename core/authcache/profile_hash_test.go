package authcache

import (
	"context"
	"errors"
	"net/http"
	"net/http/httptest"
	"net/url"
	"slices"
	"testing"

	"github.com/sandertv/gophertunnel/minecraft/service"
	"golang.org/x/oauth2"
)

type personaTokens struct{}

func (personaTokens) ServiceToken(context.Context) (*service.Token, error) {
	return &service.Token{AuthorizationHeader: "MCToken synthetic"}, nil
}

// A classic skin leaves lastUsedPersonaSlot naming the persona whose hash retail still claims.
func TestFetchProfileHashReadsTheLastUsedPersona(t *testing.T) {
	const personas = `{"slotname":"personaProfile2","profileHash":"second","personaCollection":{"universalApp":[{"arm":"wide","skin":true},{"id":"piece"}]}},
		{"slotname":"personaProfile3","profileHash":"third","personaCollection":{"universalApp":[]}}`
	for name, test := range map[string]struct {
		status  int
		body    string
		want    string
		wantErr bool
	}{
		"last used": {200, `{"profileVersion":5,"result":[` + personas + `,{"slotname":"personaProfile","profileHash":"selection","personaCollection":{"universalApp":[{"typeId":"skin","lastUsedPersonaSlot":"persona_profile_persona3"}]}}]}`, "third", false},
		"no choice": {200, `{"result":[` + personas + `]}`, "", false},
		"empty":     {200, `{"result":[]}`, "", false},
		"malformed": {200, `{"result":`, "", true},
		"refused":   {401, `{}`, "", true},
	} {
		t.Run(name, func(t *testing.T) {
			server := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
				if r.URL.Path != "/api/v1.0/appearance/retrieve" || r.Header.Get("Authorization") != "MCToken synthetic" {
					t.Errorf("unexpected request %s", r.URL)
				}
				if names := r.URL.Query()["profilenames"]; len(names) != 6 || !slices.Contains(names, "personaProfile") {
					t.Errorf("requested slots %v", names)
				}
				w.WriteHeader(test.status)
				_, _ = w.Write([]byte(test.body))
			}))
			defer server.Close()
			base, _ := url.Parse(server.URL)
			got, err := fetchProfileHash(t.Context(), server.Client(), base, personaTokens{})
			if got != test.want || (err != nil) != test.wantErr {
				t.Fatalf("hash = %q, %v; want %q", got, err, test.want)
			}
		})
	}
}

// Joins reuse a hash already read, while a failed read is tried again.
func TestAccountProfileHashIsReadOnce(t *testing.T) {
	calls := 0
	deps := defaultDerivedDeps()
	deps.profileHash = func(context.Context, service.TokenSource) (string, error) {
		if calls++; calls == 1 {
			return "", errors.New("unavailable")
		}
		return "hash", nil
	}
	account := newAccount(t.Context(), "", oauth2.StaticTokenSource(&oauth2.Token{AccessToken: "fixture"}), nil, deps)
	defer account.Close()
	if _, err := account.ProfileHash(t.Context()); err == nil {
		t.Fatal("a failed read was reported as an empty hash")
	}
	for range 2 {
		if hash, err := account.ProfileHash(t.Context()); err != nil || hash != "hash" {
			t.Fatalf("hash = %q, %v", hash, err)
		}
	}
	if calls != 2 {
		t.Fatalf("read %d times, want 2", calls)
	}
}

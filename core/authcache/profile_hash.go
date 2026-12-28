package authcache

import (
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"net/http"
	"net/url"
	"strings"

	"github.com/sandertv/gophertunnel/minecraft/service"
	"github.com/sandertv/gophertunnel/minecraft/service/persona"
)

const maxPersonaProfiles = 8 << 20 // one answer holding every persona slot

// ProfileHash returns the persona service's hash of the account's last used persona, which retail claims
// at login even while a classic skin is worn. It is empty when the account has no persona. One
// successful read serves the account runtime; a failed one is not kept, so a passing outage does not
// empty the claim of every later login.
func (s *Account) ProfileHash(ctx context.Context) (string, error) {
	if err := s.begin(); err != nil {
		return "", err
	}
	defer s.end()
	ctx, cancel := s.operationContext(ctx)
	defer cancel()
	// Credentials are prepared inside the flight, since an OAuth refresh does not end with the caller's ctx.
	return awaitFlight(s, ctx, "profile-hash", func(ctx context.Context) (string, error) {
		// Checked inside the flight, so a caller that arrives as another flight lands reuses its hash.
		if err := s.lock(ctx); err != nil {
			return "", err
		}
		cached := s.profileHash
		s.unlock()
		if cached != nil {
			return *cached, nil
		}
		hash, err := s.deps.profileHash(ctx, s)
		if err != nil {
			return "", err
		}
		if err := s.lock(ctx); err != nil {
			return "", err
		}
		s.profileHash = &hash
		s.unlock()
		return hash, nil
	})
}

// discoverProfileHash reads the hash from the discovered persona service.
func discoverProfileHash(ctx context.Context, tokens service.TokenSource) (string, error) {
	discovery, err := service.Default(ctx)
	if err != nil {
		return "", fmt.Errorf("discover persona service: %w", err)
	}
	env := new(persona.Environment)
	if err := discovery.Environment(env); err != nil {
		return "", fmt.Errorf("resolve persona service: %w", err)
	}
	return fetchProfileHash(ctx, authHTTPClient, env.ServiceURI, tokens)
}

// fetchProfileHash asks base for every persona slot and returns the hash of the last used one.
func fetchProfileHash(ctx context.Context, client *http.Client, base *url.URL, tokens service.TokenSource) (string, error) {
	const active = "personaProfile" // names the last used slot; the numbered ones hold the personas
	target := base.JoinPath("/api/v1.0/appearance/retrieve")
	target.RawQuery = url.Values{"profilenames": {
		active + "1", active + "2", active + "3", active + "4", active + "5", active,
	}}.Encode()
	request, err := http.NewRequestWithContext(ctx, http.MethodGet, target.String(), nil)
	if err != nil {
		return "", err
	}
	token, err := tokens.ServiceToken(ctx)
	if err != nil {
		return "", err
	}
	token.SetAuthHeader(request)
	request.Header.Set("Accept", "application/json")
	response, err := client.Do(request)
	if err != nil {
		return "", err
	}
	defer response.Body.Close()
	if response.StatusCode != http.StatusOK {
		return "", fmt.Errorf("persona service answered HTTP %d", response.StatusCode) // its text may name the account
	}
	var answer struct {
		Result []struct {
			Slot       string `json:"slotname"`
			Hash       string `json:"profileHash"`
			Collection struct {
				App []struct {
					LastUsed string `json:"lastUsedPersonaSlot"`
				} `json:"universalApp"`
			} `json:"personaCollection"`
		} `json:"result"`
	}
	if err := json.NewDecoder(io.LimitReader(response.Body, maxPersonaProfiles)).Decode(&answer); err != nil {
		return "", errors.New("decode persona profiles")
	}
	hashes, last := map[string]string{}, ""
	for _, profile := range answer.Result {
		hashes[profile.Slot] = profile.Hash
		for _, app := range profile.Collection.App {
			if number, ok := strings.CutPrefix(app.LastUsed, "persona_profile_persona"); ok && profile.Slot == active {
				last = active + number
			}
		}
	}
	return hashes[last], nil
}

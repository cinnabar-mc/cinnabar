package authcache

import (
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"net/http"
	"net/url"
	"slices"
	"strings"

	"github.com/sandertv/gophertunnel/minecraft/service"
	"github.com/sandertv/gophertunnel/minecraft/service/persona"
)

const (
	maxPersonaProfiles = 8 << 20           // one answer holding every persona slot
	selectionSlot      = "personaProfile"  // names the last used persona
	defaultPersonaSlot = "personaProfile3" // claimed when the selection names no persona, as in retail
)

var personaSlots = []string{"personaProfile1", "personaProfile2", defaultPersonaSlot, "personaProfile4", "personaProfile5"}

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
		return "", serviceFailure("discover persona service", err)
	}
	env := new(persona.Environment)
	if err := discovery.Environment(env); err != nil {
		return "", serviceFailure("resolve persona service", err)
	}
	return fetchProfileHash(ctx, authHTTPClient, env.ServiceURI, tokens)
}

// serviceFailure reports only the class of a failed service request, since its response may name the account.
func serviceFailure(operation string, err error) error {
	reason := OAuthFailureReason(err)
	if answer := (*service.ResponseError)(nil); errors.As(err, &answer) {
		reason = fmt.Sprintf("http_%d", answer.StatusCode)
	}
	return fmt.Errorf("%s: %s", operation, reason)
}

// lastUsedPersona returns the persona slot a selection names in either of its spellings, or the default one.
func lastUsedPersona(selection string) string {
	if number, ok := strings.CutPrefix(selection, "persona_profile_persona"); ok {
		selection = selectionSlot + number
	}
	if slices.Contains(personaSlots, selection) {
		return selection
	}
	return defaultPersonaSlot
}

// fetchProfileHash asks base for every persona slot and returns the hash of the last used one.
func fetchProfileHash(ctx context.Context, client *http.Client, base *url.URL, tokens service.TokenSource) (string, error) {
	target := base.JoinPath("/api/v1.0/appearance/retrieve")
	target.RawQuery = url.Values{"profilenames": append(slices.Clone(personaSlots), selectionSlot)}.Encode()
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
		return "", serviceFailure("read persona profiles", err)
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
					LastUsed *string `json:"lastUsedPersonaSlot"`
				} `json:"universalApp"`
			} `json:"personaCollection"`
		} `json:"result"`
	}
	if err := json.NewDecoder(io.LimitReader(response.Body, maxPersonaProfiles)).Decode(&answer); err != nil {
		return "", errors.New("decode persona profiles")
	}
	hashes, selection := map[string]string{}, ""
	for _, profile := range answer.Result {
		hashes[profile.Slot] = profile.Hash
		for _, app := range profile.Collection.App {
			if app.LastUsed != nil && profile.Slot == selectionSlot {
				selection = *app.LastUsed
			}
		}
	}
	return hashes[lastUsedPersona(selection)], nil
}

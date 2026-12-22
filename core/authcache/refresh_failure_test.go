package authcache

import (
	"bytes"
	"context"
	"errors"
	"io"
	"log/slog"
	"net"
	"net/http"
	"os"
	"path/filepath"
	"strings"
	"syscall"
	"testing"
	"time"

	"github.com/sandertv/gophertunnel/minecraft/auth"
	"golang.org/x/oauth2"
)

const providerSecret = "provider-secret-sentinel"

// tokenEndpoint answers every request of the real Microsoft refresher with answer, offline.
type tokenEndpoint struct {
	answer func(*http.Request) (*http.Response, error)
}

func (e *tokenEndpoint) RoundTrip(request *http.Request) (*http.Response, error) {
	return e.answer(request)
}

func (e *tokenEndpoint) refresh(token *oauth2.Token, _ io.Writer) oauth2.TokenSource {
	ctx := context.WithValue(context.Background(), oauth2.HTTPClient, &http.Client{Transport: e})
	return auth.AndroidConfig.TokenSource(ctx, token)
}

func endpointReply(status int, contentType, body string) func(*http.Request) (*http.Response, error) {
	return func(request *http.Request) (*http.Response, error) {
		return &http.Response{
			Status: http.StatusText(status), StatusCode: status, Header: http.Header{"Content-Type": {contentType}},
			Body: io.NopCloser(strings.NewReader(body)), Request: request,
		}, nil
	}
}

func endpointFailure(err error) func(*http.Request) (*http.Response, error) {
	return func(*http.Request) (*http.Response, error) { return nil, err }
}

func oauthRefusal(code string) func(*http.Request) (*http.Response, error) {
	return endpointReply(http.StatusBadRequest, "application/json", `{"error":"`+code+`","error_description":"`+providerSecret+`"}`)
}

// temporaryRefreshFailures are answers that say nothing about the saved sign-in, by their logged reason.
var temporaryRefreshFailures = map[string]struct {
	reason string
	answer func(*http.Request) (*http.Response, error)
}{
	"offline":      {"transport", endpointFailure(syscall.ENETUNREACH)},
	"dns":          {"transport", endpointFailure(&net.DNSError{Err: "no such host", Name: "login.live.com", IsNotFound: true})},
	"timeout":      {"timeout", endpointFailure(context.DeadlineExceeded)},
	"rate limited": {"http_429", endpointReply(http.StatusTooManyRequests, "text/plain", providerSecret)},
	"server error": {"http_503", endpointReply(http.StatusServiceUnavailable, "text/html", providerSecret)},
	"limited refusal": {"http_429:invalid_grant", endpointReply(http.StatusTooManyRequests, "application/json",
		`{"error":"invalid_grant","error_description":"`+providerSecret+`"}`)},
	"gateway refusal": {"http_503:invalid_grant", endpointReply(http.StatusServiceUnavailable, "application/json",
		`{"error":"invalid_grant","error_description":"`+providerSecret+`"}`)},
	"provider busy":  {"http_400:temporarily_unavailable", oauthRefusal("temporarily_unavailable")},
	"captive portal": {"invalid_response", endpointReply(http.StatusOK, "text/html", "<html>"+providerSecret+"</html>")},
	"proxy refusal":  {"http_403", endpointReply(http.StatusForbidden, "text/html", providerSecret)},
}

func expiredToken() *oauth2.Token {
	expired := token("saved-access", "saved-refresh")
	expired.Expiry = time.Now().Add(-time.Hour).UTC().Truncate(time.Second)
	return expired
}

func TestTemporaryRefreshFailureKeepsTheSavedSignInAndRecovers(t *testing.T) {
	for name, failure := range temporaryRefreshFailures {
		t.Run(name, func(t *testing.T) {
			path := filepath.Join(t.TempDir(), "token.json")
			saved := expiredToken()
			writeToken(t, path, saved)
			endpoint := &tokenEndpoint{answer: failure.answer}
			source, err := Source(context.Background(), Config{
				Path: path, Refresh: endpoint.refresh,
				Request: func(context.Context, io.Writer) (*oauth2.Token, error) {
					t.Error("a temporary failure asked the player to sign in again")
					return nil, errors.New("offline")
				},
			})
			if err != nil {
				t.Fatalf("Source() error = %v, want the saved sign-in", err)
			}
			assertCachedToken(t, path, saved)
			if _, err := source.Token(); err == nil || errors.Is(err, errAccountChanged) {
				t.Fatalf("Token() while failing = %v, want the refresh failure", err)
			}
			assertCachedToken(t, path, saved)

			endpoint.answer = endpointReply(http.StatusOK, "application/json",
				`{"access_token":"new-access","refresh_token":"new-refresh","token_type":"bearer","expires_in":3600}`)
			got, err := source.Token()
			if err != nil || got.AccessToken != "new-access" {
				t.Fatalf("Token() after recovery = %v, %v; want the refreshed token", got, err)
			}
			assertCachedToken(t, path, token("new-access", "new-refresh"))
		})
	}
}

func TestRejectedRefreshRequestsANewSignIn(t *testing.T) {
	for _, code := range []string{"invalid_grant", "interaction_required", "consent_required", "login_required"} {
		t.Run(code, func(t *testing.T) {
			path := filepath.Join(t.TempDir(), "token.json")
			writeToken(t, path, expiredToken())
			endpoint := &tokenEndpoint{answer: oauthRefusal(code)}
			want, requests := token("replacement", "replacement-refresh"), 0
			source, err := Source(context.Background(), Config{
				Path: path, Refresh: endpoint.refresh,
				Request: func(context.Context, io.Writer) (*oauth2.Token, error) {
					requests++
					return want, nil
				},
			})
			if err != nil || requests != 1 {
				t.Fatalf("Source() error = %v after %d sign-ins, want one new sign-in", err, requests)
			}
			assertCachedToken(t, path, want)
			if got, err := source.Token(); err != nil || got.AccessToken != want.AccessToken {
				t.Fatalf("Token() = %v, %v; want the new sign-in", got, err)
			}
		})
	}
}

func TestCancelledRefreshNeitherSignsInNorChangesTheCache(t *testing.T) {
	path := filepath.Join(t.TempDir(), "token.json")
	writeToken(t, path, expiredToken())
	before, err := os.ReadFile(path)
	if err != nil {
		t.Fatal(err)
	}
	ctx, cancel := context.WithCancel(context.Background())
	defer cancel()
	endpoint := &tokenEndpoint{answer: func(*http.Request) (*http.Response, error) {
		cancel()
		return nil, syscall.ENETUNREACH
	}}
	_, err = Source(ctx, Config{
		Path: path, Refresh: endpoint.refresh,
		Request: func(context.Context, io.Writer) (*oauth2.Token, error) {
			t.Error("a cancelled start asked the player to sign in")
			return nil, context.Canceled
		},
	})
	if !errors.Is(err, context.Canceled) {
		t.Fatalf("Source() error = %v, want cancellation", err)
	}
	if after, err := os.ReadFile(path); err != nil || string(after) != string(before) {
		t.Fatalf("cancelled start changed the saved sign-in: %v", err)
	}
}

func TestRefreshFailuresLogTheirCauseWithoutProviderText(t *testing.T) {
	for name, failure := range temporaryRefreshFailures {
		t.Run(name, func(t *testing.T) {
			output := refreshLog(t, failure.answer)
			if !strings.Contains(output, "keeping it") || !strings.Contains(output, "reason="+failure.reason+"\n") {
				t.Fatalf("log = %q, want the kept sign-in with reason %q", output, failure.reason)
			}
		})
	}
	if output := refreshLog(t, oauthRefusal("invalid_grant")); !strings.Contains(output, "rejected") ||
		!strings.Contains(output, "reason=http_400:invalid_grant\n") {
		t.Fatalf("log = %q, want the rejection", output)
	}
	if output := refreshLog(t, oauthRefusal(providerSecret)); !strings.Contains(output, "reason=http_400:unrecognized_code\n") {
		t.Fatalf("log = %q, want the provider's own code reduced to a marker", output)
	}
}

// refreshLog returns what starting with an expired sign-in logs when its refresh meets answer.
func refreshLog(t *testing.T, answer func(*http.Request) (*http.Response, error)) string {
	t.Helper()
	path := filepath.Join(t.TempDir(), "token.json")
	writeToken(t, path, expiredToken())
	var output bytes.Buffer
	_, err := Source(context.Background(), Config{
		Path: path, Refresh: (&tokenEndpoint{answer: answer}).refresh,
		Request: func(context.Context, io.Writer) (*oauth2.Token, error) {
			return token("replacement", "replacement-refresh"), nil
		},
		Logger: slog.New(slog.NewTextHandler(&output, nil)),
	})
	if err != nil {
		t.Fatal(err)
	}
	for _, secret := range []string{providerSecret, "saved-access", "saved-refresh", "login.live.com"} {
		if strings.Contains(output.String(), secret) {
			t.Fatalf("log contains %q", secret)
		}
	}
	return output.String()
}

func TestAccountStartedOfflineEndsOnlyWhenMicrosoftRejectsIt(t *testing.T) {
	path := filepath.Join(t.TempDir(), "token.json")
	writeToken(t, path, expiredToken())
	endpoint := &tokenEndpoint{answer: endpointFailure(syscall.ENETUNREACH)}
	var output bytes.Buffer
	source, err := Source(context.Background(), Config{
		Path: path, Refresh: endpoint.refresh, Logger: slog.New(slog.NewTextHandler(&output, nil)),
	})
	if err != nil {
		t.Fatal(err)
	}
	account := NewAccount(context.Background(), DerivedCachePath(path), source, nil)
	defer account.Close()
	if _, err := account.Token(); err == nil || account.Closed() {
		t.Fatalf("offline refresh = %v, closed = %v; want a failure that keeps the account", err, account.Closed())
	}
	output.Reset()
	endpoint.answer = endpointReply(http.StatusTooManyRequests, "text/plain", providerSecret)
	if _, err := account.Token(); err == nil || !strings.Contains(output.String(), "reason=http_429\n") {
		t.Fatalf("later failure = %v, log = %q; want its own cause logged", err, output.String())
	}
	endpoint.answer = oauthRefusal("invalid_grant")
	if _, err := account.Token(); !errors.Is(err, errSignInRejected) || strings.Contains(err.Error(), providerSecret) {
		t.Fatalf("rejected refresh = %v, want the controlled rejection", err)
	}
	if !account.Closed() || !account.WaitRejected(context.Background()) {
		t.Fatal("a rejected sign-in left the account running")
	}
}

func TestAccountEndedByShutdownIsNotReportedRejected(t *testing.T) {
	account := NewAccount(context.Background(), "", oauth2.StaticTokenSource(token("access", "refresh")), nil)
	_ = account.Close()
	if account.WaitRejected(context.Background()) {
		t.Fatal("closing the account was reported as a rejected sign-in")
	}
}

func TestAccountStartedOfflineAdoptsItsDerivedCacheOnRecovery(t *testing.T) {
	path := filepath.Join(t.TempDir(), "token.json")
	source := &tokenEndpoint{answer: endpointFailure(syscall.ENETUNREACH)}
	account := NewAccount(context.Background(), DerivedCachePath(path), source.refresh(expiredToken(), nil), nil)
	defer account.Close()
	if account.path != DerivedCachePath(path) {
		t.Fatalf("derived cache path = %q, want it kept for the recovered sign-in", account.path)
	}
}

package main

import (
	"context"
	"errors"
	"io"
	"path/filepath"
	"sync/atomic"
	"testing"
	"testing/synctest"
	"time"

	"github.com/hashimthearab/rust-mcbe/core/authcache"
	"github.com/hashimthearab/rust-mcbe/core/internal/testwait"
	"github.com/hashimthearab/rust-mcbe/core/proxy"
	"golang.org/x/oauth2"
)

// runWithSignInRejectedAfterStart runs a standalone core that starts offline with an expired sign-in
// and calls serve once Microsoft has rejected it. request answers each prompt for a new sign-in.
func runWithSignInRejectedAfterStart(t *testing.T, request func(context.Context) (*oauth2.Token, error), serve func(proxy.Config)) {
	t.Helper()
	path := filepath.Join(t.TempDir(), "token.json")
	expired := &oauth2.Token{AccessToken: "old", RefreshToken: "saved", Expiry: time.Now().Add(-time.Hour)}
	if _, err := authcache.Source(t.Context(), authcache.Config{
		Path:    path,
		Request: func(context.Context, io.Writer) (*oauth2.Token, error) { return expired, nil },
	}); err != nil {
		t.Fatal(err)
	}
	var online atomic.Bool
	err := run(
		t.Context(),
		[]string{"-socket-dir", t.TempDir(), "-upstream", "example.test:19132", "-auth-cache", path},
		io.Discard, io.Discard,
		func(ctx context.Context, config authcache.Config) (oauth2.TokenSource, error) {
			config.Request = func(ctx context.Context, _ io.Writer) (*oauth2.Token, error) {
				if !online.Load() {
					t.Error("an offline start requested a new sign-in")
				}
				return request(ctx)
			}
			config.Refresh = func(token *oauth2.Token, _ io.Writer) oauth2.TokenSource {
				return tokenFunc(func() (*oauth2.Token, error) {
					switch {
					case token.RefreshToken != expired.RefreshToken:
						return token, nil
					case online.Load():
						return nil, &oauth2.RetrieveError{ErrorCode: "invalid_grant"}
					default:
						return nil, errors.New("offline")
					}
				})
			}
			return authcache.Source(ctx, config)
		},
		func(_ context.Context, cfg proxy.Config) error {
			if _, err := cfg.Account.Token(); err == nil || cfg.Account.Closed() {
				t.Fatalf("offline Token() error = %v, closed %v; want an open account that cannot serve yet", err, cfg.Account.Closed())
			}
			online.Store(true)
			if _, err := cfg.Account.Token(); err == nil {
				t.Fatal("a rejected sign-in returned a token")
			}
			serve(cfg)
			return nil
		},
	)
	if err != nil {
		t.Fatalf("run() = %v", err)
	}
}

func TestStandaloneCoreAsksAgainWhenASignInLoadedOfflineIsRejected(t *testing.T) {
	synctest.Test(t, func(t *testing.T) {
		var prompts atomic.Int32
		runWithSignInRejectedAfterStart(t, func(context.Context) (*oauth2.Token, error) {
			if prompts.Add(1) == 1 {
				return nil, &oauth2.RetrieveError{ErrorCode: "expired_token"}
			}
			return &oauth2.Token{AccessToken: "new", RefreshToken: "replacement", Expiry: time.Now().Add(time.Hour)}, nil
		}, func(cfg proxy.Config) {
			testwait.Eventually(t, 2*signInRetryDelay, "a prompt after the expired one", func() bool { return prompts.Load() == 2 })
			testwait.Eventually(t, signInRetryDelay, "joins using the new sign-in", func() bool {
				token, err := cfg.CurrentAccount().Token()
				return err == nil && token.AccessToken == "new"
			})
		})
		if prompts.Load() != 2 {
			t.Fatalf("prompts = %d, want 2", prompts.Load())
		}
	})
}

func TestStandaloneCoreStopsWhileWaitingForANewSignIn(t *testing.T) {
	synctest.Test(t, func(t *testing.T) {
		waiting := make(chan struct{})
		runWithSignInRejectedAfterStart(t, func(ctx context.Context) (*oauth2.Token, error) {
			close(waiting)
			<-ctx.Done()
			return nil, ctx.Err()
		}, func(proxy.Config) { <-waiting })
	})
}

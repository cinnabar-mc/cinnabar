package main

import (
	"context"
	"log/slog"
	"sync/atomic"
	"time"

	"github.com/hashimthearab/rust-mcbe/core/authcache"
)

// signInRetryDelay separates a new sign-in that failed, such as an expired code, from the next one.
const signInRetryDelay = time.Minute

// keepSignedIn keeps the current account fresh until ctx or the account ends. When Microsoft rejects
// its sign-in, signInAgain asks the player for a new one, whose account serves later joins; a nil
// signInAgain leaves that to the control client.
func keepSignedIn(ctx context.Context, current *atomic.Pointer[authcache.Account], signInAgain func() (*authcache.Account, error), logger *slog.Logger) {
	for {
		account := current.Load()
		keepAccountFresh(account, ctx)
		if signInAgain == nil || !account.WaitRejected(ctx) {
			return
		}
		_ = account.Close()
		renewed, err := signInAgain()
		for err != nil {
			if ctx.Err() != nil {
				return
			}
			logger.Warn("new sign-in not completed; asking again later", "delay", signInRetryDelay,
				"reason", authcache.OAuthFailureReason(err), "diagnostic", authcache.FailureDiagnostic(err))
			select {
			case <-ctx.Done():
				return
			case <-time.After(signInRetryDelay):
			}
			renewed, err = signInAgain()
		}
		current.Store(renewed)
		logger.Info("signed in again")
	}
}

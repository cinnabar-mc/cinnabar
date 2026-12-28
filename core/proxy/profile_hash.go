package proxy

import (
	"context"
	"log/slog"
	"time"

	"github.com/hashimthearab/rust-mcbe/core/authcache"
	"github.com/sandertv/gophertunnel/minecraft/protocol/login"
)

const profileHashWait = 2 * time.Second // a join goes on without the hash rather than wait for a slow service

// ProfileHashFunc reads the hash of an account's persona, which is empty when it has none.
type ProfileHashFunc func(*authcache.Account, context.Context) (string, error)

// claimProfileHash claims the signed-in account's persona hash, as retail does whichever skin is worn.
func claimProfileHash(ctx context.Context, data *login.ClientData, account *authcache.Account, read ProfileHashFunc, logger *slog.Logger) {
	ctx, cancel := context.WithTimeout(ctx, profileHashWait)
	defer cancel()
	hash, err := read(account, ctx)
	if err != nil {
		logger.Warn("joining without the persona profile hash", "error", err)
		return
	}
	data.ProfileHash = hash
}

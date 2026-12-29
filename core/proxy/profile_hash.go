package proxy

import (
	"context"
	"log/slog"
	"time"

	"github.com/hashimthearab/rust-mcbe/core/authcache"
	"github.com/hashimthearab/rust-mcbe/core/internal/redact"
	"github.com/sandertv/gophertunnel/minecraft"
	"github.com/sandertv/gophertunnel/minecraft/protocol/login"
)

const profileHashWait = 2 * time.Second // a join goes on without the hash rather than wait for a slow service

// ProfileHashFunc reads the hash of an account's persona, which is empty when it has none. It must
// return once its context ends.
type ProfileHashFunc func(*authcache.Account, context.Context) (string, error)

// claimProfileHash claims the signed-in account's persona hash, as retail does whichever skin is worn. A
// failed or slow read claims an empty one, whatever data claimed before.
func claimProfileHash(ctx context.Context, data *login.ClientData, account *authcache.Account, read ProfileHashFunc, logger *slog.Logger) {
	ctx, cancel := context.WithTimeout(ctx, profileHashWait)
	defer cancel()
	hash, err := read(account, ctx)
	if err != nil {
		logger.Warn("joining without the persona profile hash", "error", redact.Error(err))
		hash = ""
	}
	data.ProfileHash = hash
	sortClaims(data, "ProfileHash")
}

// claimPersona claims the persona hash when dialer signs in with an account. Only an account's first login in
// a join waits for it; its later hops claim the same value.
func (connections *preparedConnections) claimPersona(ctx context.Context, target *resolvedUpstreamTarget, dialer *minecraft.Dialer) {
	account, ok := dialer.TokenSource.(*authcache.Account)
	if !ok || connections.profileHash == nil {
		return
	}
	read := connections.profileHash
	if known := target.profileHash; target.profileAccount == account {
		read = func(*authcache.Account, context.Context) (string, error) { return known, nil }
	}
	claimProfileHash(ctx, &dialer.ClientData, account, read, connections.logger)
	target.profileHash, target.profileAccount = dialer.ClientData.ProfileHash, account
}

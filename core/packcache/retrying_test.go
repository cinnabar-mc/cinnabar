package packcache

import (
	"context"
	"errors"
	"os"
	"path/filepath"
	"testing"

	"github.com/google/uuid"
)

func openerFor(root string) func() (Opened, error) {
	return func() (Opened, error) { return New(root, WithQuota(1<<20)) }
}

// TestRetryingRecoversOnceThePreviousHolderReleasesTheCache reproduces a client that starts
// while the previous client's core still holds the cache lease: the packs the previous
// session downloaded must be served as soon as the lease frees, not only after a restart.
func TestRetryingRecoversOnceThePreviousHolderReleasesTheCache(t *testing.T) {
	root := filepath.Join(secureTempDir(t), "objects")
	holder, err := New(root, WithQuota(1<<20))
	if err != nil {
		t.Fatal(err)
	}
	pack, key, _ := testPack(t, uuid.New(), "1.0.0", "earlier session")
	if err := holder.Store(context.Background(), key, pack); err != nil {
		t.Fatal(err)
	}

	cache, err := NewRetrying(openerFor(root))
	t.Cleanup(func() { _ = cache.Close() })
	if !errors.Is(err, ErrInUse) {
		t.Fatalf("NewRetrying while the lease is held = %v, want ErrInUse", err)
	}

	if got, err := cache.Load(context.Background(), key); !errors.Is(err, ErrInUse) || got != nil {
		t.Fatalf("Load while the lease is held = %v, %v; want ErrInUse", got, err)
	}
	if err := cache.Store(context.Background(), key, pack); !errors.Is(err, ErrInUse) {
		t.Fatalf("Store while the lease is held = %v; want ErrInUse", err)
	}
	if _, _, _, err := cache.Reference(pack); !errors.Is(err, ErrInUse) {
		t.Fatalf("Reference while the lease is held = %v; want ErrInUse", err)
	}

	if err := holder.Close(); err != nil {
		t.Fatal(err)
	}
	got, err := cache.Load(context.Background(), key)
	if err != nil || got == nil {
		t.Fatalf("Load after the lease was released = %v, %v; want the earlier session's pack", got, err)
	}
}

func TestRetryingOpensImmediatelyWhenTheCacheIsFree(t *testing.T) {
	root := filepath.Join(secureTempDir(t), "objects")
	cache, err := NewRetrying(openerFor(root))
	if err != nil {
		t.Fatalf("NewRetrying on a free root = %v", err)
	}
	pack, key, _ := testPack(t, uuid.New(), "1.0.0", "free")
	if err := cache.Store(context.Background(), key, pack); err != nil {
		t.Fatal(err)
	}
	path, checksum, release, err := cache.Reference(pack)
	if err != nil {
		t.Fatalf("Reference = %v", err)
	}
	release()
	if checksum != pack.Checksum() {
		t.Fatal("Reference returned another archive's checksum")
	}
	if _, err := os.Stat(path); err != nil {
		t.Fatalf("lent archive missing: %v", err)
	}
	if err := cache.Close(); err != nil {
		t.Fatal(err)
	}
	reopened, err := New(root, WithQuota(1<<20))
	if err != nil {
		t.Fatalf("Close did not release the lease: %v", err)
	}
	defer reopened.Close()
	if got, err := reopened.Load(context.Background(), key); err != nil || got == nil {
		t.Fatalf("stored pack lost: %v, %v", got, err)
	}
}

func TestRetryingCloseStopsRetriesAndIsIdempotent(t *testing.T) {
	root := filepath.Join(secureTempDir(t), "objects")
	holder, err := New(root, WithQuota(1<<20))
	if err != nil {
		t.Fatal(err)
	}
	defer holder.Close()
	cache, _ := NewRetrying(openerFor(root))
	if err := cache.Close(); err != nil {
		t.Fatal(err)
	}
	if err := cache.Close(); err != nil {
		t.Fatal(err)
	}
	if err := holder.Close(); err != nil {
		t.Fatal(err)
	}
	_, key, _ := testPack(t, uuid.New(), "1.0.0", "closed")
	if _, err := cache.Load(context.Background(), key); !errors.Is(err, ErrClosed) {
		t.Fatalf("Load after Close = %v; a closed cache must not reopen the root", err)
	}
	reopened, err := New(root, WithQuota(1<<20))
	if err != nil {
		t.Fatalf("closed Retrying took the lease: %v", err)
	}
	_ = reopened.Close()
}

// TestRetryingDoesNotReopenAfterAFailureOtherThanABusyLease keeps a broken cache from rescanning
// its root for every pack offered in a join.
func TestRetryingDoesNotReopenAfterAFailureOtherThanABusyLease(t *testing.T) {
	broken := errors.New("evict failed")
	opens := 0
	cache, err := NewRetrying(func() (Opened, error) {
		opens++
		return nil, broken
	})
	if !errors.Is(err, broken) {
		t.Fatalf("NewRetrying = %v, want the open failure", err)
	}
	_, key, _ := testPack(t, uuid.New(), "1.0.0", "broken")
	for range 3 {
		if _, err := cache.Load(context.Background(), key); err == nil {
			t.Fatal("Load through a broken cache succeeded")
		}
	}
	if opens != 1 {
		t.Fatalf("opens = %d, want 1", opens)
	}
	if err := cache.Close(); err != nil {
		t.Fatal(err)
	}
}

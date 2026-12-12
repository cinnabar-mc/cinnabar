package packcache

import (
	"context"
	"errors"
	"io"
	"sync"

	"github.com/sandertv/gophertunnel/minecraft"
	"github.com/sandertv/gophertunnel/minecraft/resource"
)

// Opened is a process-owned cache that must be closed.
type Opened interface {
	minecraft.ResourcePackCache
	io.Closer
	Reference(*resource.Pack) (path string, checksum [32]byte, release func(), err error)
}

// Retrying is a minecraft.ResourcePackCache that reopens its cache on use while another process holds the root lease.
type Retrying struct {
	open    func() (Opened, error)
	changed func(available bool, err error)

	mu      sync.Mutex
	cache   Opened
	failing bool
	closed  bool // set by Close or by an open failure other than ErrInUse; nothing reopens the cache afterwards
}

// NewRetrying opens the cache once and returns a cache that, while the root lease is held
// elsewhere, opens it again on later use. changed, which may be nil, runs when opening first
// fails, when a failure ends the retries (available is false, with the cause), and when a later
// attempt succeeds (available is true). It never runs for an open that succeeds without a
// preceding failure. It must not call the cache.
func NewRetrying(open func() (Opened, error), changed func(available bool, err error)) *Retrying {
	r := &Retrying{open: open, changed: changed}
	_, _ = r.acquire()
	return r
}

// acquire returns the open cache, opening it when it is not open yet.
func (r *Retrying) acquire() (Opened, error) {
	r.mu.Lock()
	if r.closed {
		r.mu.Unlock()
		return nil, ErrClosed
	}
	if r.cache != nil {
		cache := r.cache
		r.mu.Unlock()
		return cache, nil
	}
	cache, err := r.open()
	if err != nil {
		r.closed = !errors.Is(err, ErrInUse)
		report := !r.failing || r.closed
		r.failing = true
		r.mu.Unlock()
		if report && r.changed != nil {
			r.changed(false, err)
		}
		return nil, err
	}
	r.cache = cache
	recovered := r.failing
	r.failing = false
	r.mu.Unlock()
	if recovered && r.changed != nil {
		r.changed(true, nil)
	}
	return cache, nil
}

// Load returns the cached pack, a miss, or the open error while the cache cannot be opened.
func (r *Retrying) Load(ctx context.Context, key minecraft.ResourcePackCacheKey) (*resource.Pack, error) {
	cache, err := r.acquire()
	if err != nil {
		return nil, err
	}
	return cache.Load(ctx, key)
}

// Store persists pack, or returns the open error while the cache cannot be opened.
func (r *Retrying) Store(ctx context.Context, key minecraft.ResourcePackCacheKey, pack *resource.Pack) error {
	cache, err := r.acquire()
	if err != nil {
		return err
	}
	return cache.Store(ctx, key, pack)
}

// Reference lends pack's cached archive. It fails while the cache cannot be opened, and the
// caller then streams the archive instead.
func (r *Retrying) Reference(pack *resource.Pack) (string, [32]byte, func(), error) {
	cache, err := r.acquire()
	if err != nil {
		return "", [32]byte{}, nil, err
	}
	return cache.Reference(pack)
}

// Close closes the cache if it is open. Later operations fail with ErrClosed. Close is idempotent.
func (r *Retrying) Close() error {
	r.mu.Lock()
	r.closed = true
	cache := r.cache
	r.cache = nil
	r.mu.Unlock()
	if cache == nil {
		return nil
	}
	return cache.Close()
}

var _ Opened = (*Retrying)(nil)

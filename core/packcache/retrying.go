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
}

// archiveLender is implemented by caches that can lend an on-disk archive.
type archiveLender interface {
	Reference(*resource.Pack) (path string, checksum [32]byte, release func(), err error)
}

// Retrying is a minecraft.ResourcePackCache that reopens its cache on use while another process holds the root lease.
type Retrying struct {
	open func() (Opened, error)

	mu     sync.Mutex
	cache  Opened
	closed bool // set by Close or by an open failure other than ErrInUse; nothing reopens the cache afterwards
}

// NewRetrying opens the cache once and returns a cache that, while the root lease is held
// elsewhere, opens it again on later use. The error is the first open's failure, if any.
func NewRetrying(open func() (Opened, error)) (*Retrying, error) {
	r := &Retrying{open: open}
	_, err := r.acquire()
	return r, err
}

// acquire returns the open cache, opening it when it is not open yet.
func (r *Retrying) acquire() (Opened, error) {
	r.mu.Lock()
	defer r.mu.Unlock()
	if r.closed {
		return nil, ErrClosed
	}
	if r.cache != nil {
		return r.cache, nil
	}
	cache, err := r.open()
	if err != nil {
		r.closed = !errors.Is(err, ErrInUse)
		return nil, err
	}
	r.cache = cache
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

// Reference lends pack's cached archive. It fails while the cache cannot be opened or
// cannot lend archives, and the caller then streams the archive instead.
func (r *Retrying) Reference(pack *resource.Pack) (string, [32]byte, func(), error) {
	cache, err := r.acquire()
	if err != nil {
		return "", [32]byte{}, nil, err
	}
	lender, ok := cache.(archiveLender)
	if !ok {
		return "", [32]byte{}, nil, errors.New("packcache: cache cannot lend archives")
	}
	return lender.Reference(pack)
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

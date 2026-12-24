//go:build joinprofile

// Package joinprofile records diagnostic join timings only in tagged developer builds.
package joinprofile

import (
	"context"
	"log/slog"
	"time"
)

// Enabled selects timing instrumentation in developer builds.
const Enabled = true

type contextKey struct{}
type attempt struct {
	id      uint64
	started time.Time
}

// Start associates the local client's correlation ID with this session alone.
func Start(ctx context.Context, id uint64) context.Context {
	if id == 0 {
		return ctx
	}
	ctx = context.WithValue(ctx, contextKey{}, attempt{id, time.Now()})
	Mark(ctx, "core_connect_received")
	return ctx
}

// Active reports whether milestones for this join would be recorded.
func Active(ctx context.Context) bool {
	_, ok := ctx.Value(contextKey{}).(attempt)
	return ok && slog.Default().Enabled(ctx, slog.LevelDebug)
}

// Mark records one milestone relative to the core receiving the request.
func Mark(ctx context.Context, stage string) {
	if p, ok := ctx.Value(contextKey{}).(attempt); ok {
		p.mark(stage)
	}
}

func (p attempt) mark(stage string) {
	slog.Debug("join milestone", "join_profile_id", p.id, "stage", stage, "core_elapsed_ms", float64(time.Since(p.started).Microseconds())/1000)
}

// Stage returns a completion callback for a section that may overlap other sections.
func Stage(ctx context.Context, stage string) func() {
	p, ok := ctx.Value(contextKey{}).(attempt)
	if !ok {
		return func() {}
	}
	started := time.Now()
	Mark(ctx, stage)
	return func() {
		slog.Debug("join section ended", "join_profile_id", p.id, "stage", stage, "duration_ms", float64(time.Since(started).Microseconds())/1000, "core_elapsed_ms", float64(time.Since(p.started).Microseconds())/1000)
	}
}

// Logger attaches a session's correlation ID without changing a shared logger.
func Logger(ctx context.Context, logger *slog.Logger) *slog.Logger {
	if p, ok := ctx.Value(contextKey{}).(attempt); ok {
		return logger.With("join_profile_id", p.id)
	}
	return logger
}

// StageLogger returns logger, or the default for nil, also marking a milestone for each record whose
// message is a key of stages, even one logger drops. It never reads a record's attributes.
func StageLogger(ctx context.Context, logger *slog.Logger, stages map[string]string) *slog.Logger {
	p, ok := ctx.Value(contextKey{}).(attempt)
	if !ok {
		return logger
	}
	if logger == nil {
		logger = slog.Default()
	}
	return slog.New(stageHandler{Handler: logger.Handler(), owner: p, stages: stages})
}

type stageHandler struct {
	slog.Handler
	owner  attempt
	stages map[string]string
}

// Enabled accepts every record, as a stage may be logged below the wrapped handler's level.
func (stageHandler) Enabled(context.Context, slog.Level) bool { return true }

func (h stageHandler) Handle(ctx context.Context, record slog.Record) error {
	if stage, ok := h.stages[record.Message]; ok {
		h.owner.mark(stage)
	}
	if !h.Handler.Enabled(ctx, record.Level) {
		return nil
	}
	return h.Handler.Handle(ctx, record)
}

func (h stageHandler) WithAttrs(attrs []slog.Attr) slog.Handler {
	h.Handler = h.Handler.WithAttrs(attrs)
	return h
}

func (h stageHandler) WithGroup(name string) slog.Handler {
	h.Handler = h.Handler.WithGroup(name)
	return h
}

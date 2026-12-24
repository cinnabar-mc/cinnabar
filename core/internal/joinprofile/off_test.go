package joinprofile

import (
	"log/slog"
	"net/http"
	"testing"
)

// Shipping builds, and developer joins without a correlation ID, must not pay for the profiler.
func TestProfilerOffAllocatesNothing(t *testing.T) {
	var id uint64 = 42
	if Enabled {
		id = 0
	}
	ctx, logger, client := t.Context(), slog.Default(), http.DefaultClient
	if allocs := testing.AllocsPerRun(100, func() {
		joined := Start(ctx, id)
		Mark(joined, "stage")
		Stage(joined, "stage")()
		if Active(joined) || joined != ctx || Logger(joined, logger) != logger || HTTPClient(joined, client) != client {
			t.Error("profiler changed an unprofiled join")
		}
	}); allocs != 0 {
		t.Fatalf("profiler allocated %v times per join", allocs)
	}
}

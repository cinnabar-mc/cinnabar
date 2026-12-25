package joinprofile

import (
	"bytes"
	"log"
	"log/slog"
	"net/http"
	"testing"
)

// Shipping builds, and developer joins without a correlation ID, must not pay for the profiler or
// record anything, even with debug logs on.
func TestProfilerOffAllocatesNothing(t *testing.T) {
	output := recordDebugLogs(t)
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
	if output.Len() != 0 {
		t.Fatalf("profiler recorded an unprofiled join:\n%s", output)
	}
}

// recordDebugLogs collects everything the default logger writes until the test ends. SetDefault also
// redirects package log, which would otherwise feed the restored logger back into itself.
func recordDebugLogs(t *testing.T) *bytes.Buffer {
	t.Helper()
	output, previous := new(bytes.Buffer), slog.Default()
	writer, flags := log.Writer(), log.Flags()
	slog.SetDefault(slog.New(slog.NewTextHandler(output, &slog.HandlerOptions{Level: slog.LevelDebug})))
	log.SetOutput(writer)
	log.SetFlags(flags)
	t.Cleanup(func() { slog.SetDefault(previous) })
	return output
}

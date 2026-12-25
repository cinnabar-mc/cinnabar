package proxy

import (
	"fmt"
	"testing"
	"time"
)

// measuredUpstream reports a fixed half-RTT estimate.
type measuredUpstream struct {
	*fakeUpstream
	half time.Duration
}

// Latency returns the configured half-RTT estimate.
func (upstream measuredUpstream) Latency() time.Duration { return upstream.half }

// Vanilla halves the selected ICE pair's round trip, truncated to whole milliseconds.
func TestLatencySamplerReportsVanillaPing(t *testing.T) {
	base := newFakeUpstream(nil)
	for _, test := range []struct {
		name string
		half time.Duration
		want *uint32
	}{
		{"even round trip", 17750 * time.Microsecond, new(uint32(17))},
		{"odd round trip", 24999 * time.Microsecond, new(uint32(24))},
		{"under a millisecond", 300 * time.Microsecond, new(uint32(0))},
		{"unmeasured", 0, nil},
	} {
		got := latencySampler(measuredUpstream{fakeUpstream: base, half: test.half})()
		if (got == nil) != (test.want == nil) || got != nil && *got != *test.want {
			t.Fatalf("%s: got %s, want %s", test.name, describeMillis(got), describeMillis(test.want))
		}
	}
}

// describeMillis formats an optional millisecond sample for failure messages.
func describeMillis(millis *uint32) string {
	if millis == nil {
		return "unknown"
	}
	return fmt.Sprintf("%dms", *millis)
}

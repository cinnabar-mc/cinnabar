package main

import (
	"testing"
)

func TestRetailReservedManifestIsSortedDisjointAndExact(t *testing.T) {
	count := 0
	var previous uint32
	for index, span := range retailReservedRanges {
		if span.first > span.last {
			t.Fatalf("range %d is inverted: %d..%d", index, span.first, span.last)
		}
		if index != 0 && span.first <= previous {
			t.Fatalf("range %d starts at %d after %d", index, span.first, previous)
		}
		count += int(span.last-span.first) + 1
		previous = span.last
	}
	if count != retailReservedCount {
		t.Fatalf("manifest contains %d IDs, want %d", count, retailReservedCount)
	}
	for id := uint32(0); id < physicsRecordCount; id++ {
		found := isRetailReservedSequentialID(id)
		listed := false
		for _, span := range retailReservedRanges {
			listed = listed || id >= span.first && id <= span.last
		}
		if found != listed {
			t.Fatalf("membership mismatch for ID %d", id)
		}
	}
}

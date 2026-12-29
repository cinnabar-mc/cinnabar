package authcache

import "testing"

// The vector pins retail's salt, input order and truncation.
func TestWin32DeviceIDMatchesRetailDerivation(t *testing.T) {
	const want = "cce5c55d799a14039c0f3ead28b87e53"
	if got := win32DeviceID("01234567-89ab-cdef-0123-456789abcdef"); got != want {
		t.Fatalf("device ID = %q, want %q", got, want)
	}
	if got := win32DeviceID(""); got != "" {
		t.Fatalf("missing machine GUID gave device ID %q", got)
	}
}

package authcache

import (
	"os"
	"path/filepath"
	"strings"
	"testing"

	"github.com/sandertv/gophertunnel/minecraft/device"
	"github.com/sandertv/gophertunnel/minecraft/protocol"
	"github.com/sandertv/gophertunnel/minecraft/protocol/login"
)

// A placeholder record is repaired once and then remains a usable persisted profile.
func TestLoadDeviceRepairsInvalidIdentityMaterial(t *testing.T) {
	for _, id := range []string{"", "malformed", strings.Repeat("0", 32), "00000000-0000-0000-0000-000000000000"} {
		t.Run("id="+id, func(t *testing.T) {
			path := filepath.Join(t.TempDir(), "device.json")
			if err := os.WriteFile(path, []byte(`{"os":8,"id":"`+id+`"}`), 0o600); err != nil {
				t.Fatal(err)
			}
			first, err := loadDevice(path, device.Profile{OS: protocol.DeviceWin32})
			if err != nil || first.ID == login.DeviceID(id) || first.ID == "" || first.ID == login.DeviceID(strings.Repeat("0", 32)) {
				t.Fatalf("invalid profile was not repaired: %+v, %v", first, err)
			}
			again, err := loadDevice(path, device.Profile{OS: protocol.DeviceWin32})
			if err != nil || again.ID != first.ID {
				t.Fatalf("repaired profile changed: %+v -> %+v, %v", first, again, err)
			}
		})
	}
}

func TestFormatWindowsDeviceModelMatchesEasFormattingAndDropsOEMPlaceholders(t *testing.T) {
	cases := []struct {
		name         string
		manufacturer string
		product      string
		want         string
	}{
		{name: "manufacturer and product", manufacturer: "LENOVO", product: "20WNS1F800", want: "LENOVO 20WNS1F800"},
		{name: "trims whitespace", manufacturer: "  Dell Inc. ", product: " XPS 15 9530\t", want: "Dell Inc. XPS 15 9530"},
		{name: "avoids duplicate prefix", manufacturer: "HP", product: "hp Pavilion Gaming Laptop", want: "hp Pavilion Gaming Laptop"},
		{name: "same manufacturer and product", manufacturer: "Framework", product: "framework", want: "framework"},
		{name: "drops oem placeholders", manufacturer: "System manufacturer", product: "To Be Filled By O.E.M.", want: ""},
		{name: "product placeholder keeps manufacturer", manufacturer: "ASUSTeK COMPUTER INC.", product: "Default string", want: "ASUSTeK COMPUTER INC."},
		{name: "manufacturer placeholder keeps product", manufacturer: "None", product: "Custom Workstation", want: "Custom Workstation"},
	}
	for _, tc := range cases {
		t.Run(tc.name, func(t *testing.T) {
			if got := formatWindowsDeviceModel(tc.manufacturer, tc.product); got != tc.want {
				t.Fatalf("formatWindowsDeviceModel(%q, %q) = %q, want %q", tc.manufacturer, tc.product, got, tc.want)
			}
		})
	}
}

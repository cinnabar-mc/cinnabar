package clientplatform

import (
	"encoding/json"
	"strings"
	"testing"

	"github.com/sandertv/gophertunnel/minecraft/service"
)

func TestTokenConfigEncodesWindowsIdentityWithNonNullCapabilities(t *testing.T) {
	cfg := TokenConfig()
	if cfg.Device.Platform != service.PlatformWindows10 {
		t.Fatalf("Platform = %q, want %q", cfg.Device.Platform, service.PlatformWindows10)
	}
	if cfg.Device.Type != service.DeviceTypeWindows10 {
		t.Fatalf("Type = %q, want %q", cfg.Device.Type, service.DeviceTypeWindows10)
	}
	if cfg.Device.StorePlatform != service.StorePlatformUWPStore {
		t.Fatalf("StorePlatform = %q, want %q", cfg.Device.StorePlatform, service.StorePlatformUWPStore)
	}
	if cfg.Device.ApplicationType != service.ApplicationTypeMinecraftPE {
		t.Fatalf("ApplicationType = %q, want %q", cfg.Device.ApplicationType, service.ApplicationTypeMinecraftPE)
	}
	if cfg.Device.Capabilities == nil || len(cfg.Device.Capabilities) != 0 {
		t.Fatalf("Capabilities = %#v, want empty non-nil slice", cfg.Device.Capabilities)
	}

	raw, err := json.Marshal(cfg.Device)
	if err != nil {
		t.Fatal(err)
	}
	if !strings.Contains(string(raw), `"capabilities":[]`) {
		t.Fatalf("serialized device missing empty JSON array capabilities: %s", raw)
	}
}

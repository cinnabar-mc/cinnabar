// Package clientplatform identifies the desktop build to Minecraft services.
package clientplatform

import "github.com/sandertv/gophertunnel/minecraft/service"

const (
	Platform    = service.PlatformWindows10
	SubPlatform = "Win32"
)

// TokenConfig gives every authenticated service the same Windows desktop identity.
// Setting Capabilities to an empty slice avoids serializing `"capabilities":null` on wire requests.
func TokenConfig() service.TokenConfig {
	return service.TokenConfig{
		Device: service.DeviceConfig{
			ApplicationType: service.ApplicationTypeMinecraftPE,
			Capabilities:    []string{},
			Platform:        Platform,
			StorePlatform:   service.StorePlatformUWPStore,
			Type:            service.DeviceTypeWindows10,
		},
	}
}

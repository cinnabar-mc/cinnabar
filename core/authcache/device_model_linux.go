//go:build linux && !android

package authcache

import "os"

// nativeDeviceModel reads the hardware product name when firmware exposes it.
func nativeDeviceModel() string {
	model, _ := os.ReadFile("/sys/class/dmi/id/product_name")
	return cleanDeviceModelPart(string(model))
}

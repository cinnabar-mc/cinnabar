package authcache

import (
	"context"
	"os/exec"
	"time"
)

// nativeDeviceModel reads Android's public product names, leaving the model empty when unavailable.
func nativeDeviceModel() string {
	return androidDeviceModel(androidProperty("ro.product.manufacturer"), androidProperty("ro.product.model"))
}

// androidProperty reads one system property, empty when unavailable.
func androidProperty(name string) string {
	ctx, cancel := context.WithTimeout(context.Background(), 2*time.Second)
	defer cancel()
	value, _ := exec.CommandContext(ctx, "/system/bin/getprop", name).Output()
	return string(value)
}

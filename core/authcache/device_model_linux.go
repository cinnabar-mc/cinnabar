//go:build linux && !android

package authcache

import "os"

// nativeDeviceModel reports the firmware names the way the Windows login platform does. Linux has no
// manufacturer-set device form, so it stays unknown.
func nativeDeviceModel() string {
	product, _ := os.ReadFile("/sys/class/dmi/id/product_name")
	manufacturer, _ := os.ReadFile("/sys/class/dmi/id/sys_vendor")
	return desktopDeviceModel(string(product), string(manufacturer), unknownDeviceForm)
}

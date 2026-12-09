package authcache

import "golang.org/x/sys/windows/registry"

// nativeDeviceModel reads the firmware manufacturer and product name without collecting identifying registry values.
func nativeDeviceModel() string {
	key, err := registry.OpenKey(registry.LOCAL_MACHINE, `HARDWARE\DESCRIPTION\System\BIOS`, registry.QUERY_VALUE)
	if err != nil {
		return ""
	}
	defer key.Close()
	manufacturer, _, _ := key.GetStringValue("SystemManufacturer")
	product, _, _ := key.GetStringValue("SystemProductName")
	return formatWindowsDeviceModel(manufacturer, product)
}

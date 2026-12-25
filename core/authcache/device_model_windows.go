package authcache

import (
	"unsafe"

	"golang.org/x/sys/windows"
	"golang.org/x/sys/windows/registry"
)

var convertDeviceFamilyInfo = windows.NewLazySystemDLL("ntdll.dll").NewProc("RtlConvertDeviceFamilyInfoToString")

// nativeDeviceModel reads the firmware names without collecting identifying registry values.
func nativeDeviceModel() string {
	key, err := registry.OpenKey(registry.LOCAL_MACHINE, `HARDWARE\DESCRIPTION\System\BIOS`, registry.QUERY_VALUE)
	if err != nil {
		return ""
	}
	defer key.Close()
	product, _, _ := key.GetStringValue("SystemProductName")
	manufacturer, _, _ := key.GetStringValue("SystemManufacturer")
	return desktopDeviceModel(product, manufacturer, nativeDeviceForm())
}

// nativeDeviceForm reads the form the manufacturer set, such as "Notebook"; empty when unavailable.
func nativeDeviceForm() string {
	if convertDeviceFamilyInfo.Find() != nil {
		return ""
	}
	var family, form [64]uint16
	familyBytes, formBytes := uint32(unsafe.Sizeof(family)), uint32(unsafe.Sizeof(form))
	status, _, _ := convertDeviceFamilyInfo.Call(
		uintptr(unsafe.Pointer(&familyBytes)), uintptr(unsafe.Pointer(&formBytes)),
		uintptr(unsafe.Pointer(&family[0])), uintptr(unsafe.Pointer(&form[0])),
	)
	if status != 0 {
		return ""
	}
	return windows.UTF16ToString(form[:])
}

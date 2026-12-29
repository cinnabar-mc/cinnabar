package authcache

import (
	"github.com/sandertv/gophertunnel/minecraft/protocol/login"
	"golang.org/x/sys/windows/registry"
)

// NativeLoginDeviceID returns the DeviceId retail Bedrock claims on this machine, or an empty ID when the
// registry has no machine GUID. Only the hash leaves this function.
func NativeLoginDeviceID() login.DeviceID {
	key, err := registry.OpenKey(registry.LOCAL_MACHINE, `SOFTWARE\Microsoft\Cryptography`, registry.QUERY_VALUE|registry.WOW64_64KEY)
	if err != nil {
		return ""
	}
	defer key.Close()
	guid, _, _ := key.GetStringValue("MachineGuid")
	return win32DeviceID(guid)
}

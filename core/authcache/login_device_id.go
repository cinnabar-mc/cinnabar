package authcache

import (
	"crypto/sha256"
	"encoding/hex"

	"github.com/sandertv/gophertunnel/minecraft/protocol/login"
)

// win32DeviceIDSalt is the text retail Windows Bedrock appends to the machine GUID before hashing.
const win32DeviceIDSalt = "MinecraftBedrockSalt"

// win32DeviceID returns the DeviceId retail Windows Bedrock derives from the registry's MachineGuid: the
// first 32 hex digits of a salted SHA-256. An empty GUID has no ID.
func win32DeviceID(machineGUID string) login.DeviceID {
	if machineGUID == "" {
		return ""
	}
	sum := sha256.Sum256([]byte(machineGUID + win32DeviceIDSalt))
	return login.DeviceID(hex.EncodeToString(sum[:16]))
}

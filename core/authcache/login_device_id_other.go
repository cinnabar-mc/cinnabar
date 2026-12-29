//go:build !windows

package authcache

import "github.com/sandertv/gophertunnel/minecraft/protocol/login"

// NativeLoginDeviceID is empty where retail's device ID source is unknown; signed-in logins then claim LoginDeviceID.
func NativeLoginDeviceID() login.DeviceID { return "" }

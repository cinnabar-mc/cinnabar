package authcache

import (
	"crypto/sha256"
	"encoding/hex"
	"encoding/json"
	"os"
	"path/filepath"
	"runtime"
	"strings"
	"time"

	"github.com/hashimthearab/rust-mcbe/core/internal/lockfile"

	"github.com/sandertv/gophertunnel/minecraft/device"
	"github.com/sandertv/gophertunnel/minecraft/protocol"
	"github.com/sandertv/gophertunnel/minecraft/protocol/login"
)

// maxDeviceProfileBytes bounds the saved profile, a few short JSON strings.
const maxDeviceProfileBytes = 4 << 10

// deviceLeaseTimeout bounds the wait for another core initializing the same profile.
const deviceLeaseTimeout = 10 * time.Second

// LoadDevice reports a compatible login OS and the host hardware model, keeping the saved device ID.
// Cores sharing path hold a lease across profile updates. An empty path keeps a new ID in memory. The
// error reports a profile that could not be saved; the profile is still usable.
func LoadDevice(path string) (device.Profile, error) {
	return loadDevice(path, device.Profile{OS: loginDeviceOS(runtime.GOOS), Model: strings.TrimSpace(nativeDeviceModel())})
}

// loadDevice refreshes login claims and reuses a saved ID when its format matches the profile.
func loadDevice(path string, profile device.Profile) (device.Profile, error) {
	format := login.ClientData{DeviceOS: profile.OS}.ExpectedDeviceIDFormat()
	if format == login.DeviceIDFormatInvalid {
		format = login.DeviceIDFormatLowerHexString
	}
	profile.ID = format.Generate()
	if path == "" {
		return profile, nil
	}
	if err := os.MkdirAll(filepath.Dir(path), 0o700); err != nil {
		return profile, err
	}
	lease, err := lockfile.Acquire(path+".lock", deviceLeaseTimeout)
	if err != nil {
		if saved, ok := readDevice(path); ok && saved.ID.Format() == format {
			profile.ID = saved.ID
			return profile, nil
		}
		return profile, err
	}
	defer lease.Close()
	if saved, ok := readDevice(path); ok && saved.ID.Format() == format {
		profile.ID = saved.ID
		if saved == profile {
			return profile, nil
		}
	}
	serialized, err := json.Marshal(profile)
	if err != nil {
		return profile, err
	}
	return profile, savePrivate(path, serialized)
}

// LoginDeviceID returns the device ID a login claims for profile when NativeLoginDeviceID has none. Vanilla's
// Win32 ID is a hash rather than a UUID, so the saved one is hashed, unsaved, as OfflineIdentity derives from it.
func LoginDeviceID(profile device.Profile) login.DeviceID {
	if profile.OS != protocol.DeviceWin32 {
		return profile.ID
	}
	sum := sha256.Sum256([]byte("cinnabar:login-device:v1:" + profile.ID))
	return login.DeviceID(hex.EncodeToString(sum[:16]))
}

// readDevice reads a saved profile without treating an old OS or fabricated model as authoritative.
func readDevice(path string) (device.Profile, bool) {
	saved, err := loadPrivate(path, maxDeviceProfileBytes)
	if err != nil {
		return device.Profile{}, false
	}
	var profile device.Profile
	if json.Unmarshal(saved, &profile) != nil {
		return device.Profile{}, false
	}
	_, valid := deviceIdentityBytes(profile.ID)
	return profile, valid
}

// loginDeviceOS maps the build target to a device platform accepted at login.
func loginDeviceOS(goos string) protocol.DeviceOS {
	switch goos {
	case "android":
		return protocol.DeviceAndroid
	case "ios":
		return protocol.DeviceIOS
	case "darwin":
		return protocol.DeviceOSX
	case "windows", "linux":
		// Linux uses the Windows desktop service identity and its login platform.
		return protocol.DeviceWin32
	default:
		return protocol.DeviceUnknown
	}
}

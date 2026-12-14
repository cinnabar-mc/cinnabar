package proxy

import (
	"net"
	"slices"
	"strings"

	"github.com/pion/webrtc/v4"
	"github.com/wlynxg/anet"
)

// vanillaSCTPReceiveWindow is the SCTP receive buffer of vanilla's NetherNet transport: libwebrtc's
// DcSctpTransport leaves dcsctp's max_receiver_window_buffer_size at its 5 MiB default. A receiver
// completes only messages that fit its buffer. With pion's 1 MiB default, one larger SCTP message
// from a server, which vanilla receives, stalls the connection with the association still open.
const vanillaSCTPReceiveWindow = 5 << 20

// netherNetSettings is the WebRTC configuration shared by every NetherNet connection the core makes.
// It gathers host candidates only where vanilla's libwebrtc does: an offer that also lists every
// stopped bridge and hardware-derived IPv6 address of a busy host goes unanswered by some servers.
func netherNetSettings() webrtc.SettingEngine {
	var settings webrtc.SettingEngine
	settings.SetSCTPMaxReceiveBufferSize(vanillaSCTPReceiveWindow)
	settings.SetInterfaceFilter(vanillaInterfaceFilter(anet.Interfaces))
	settings.SetIPFilter(vanillaGathersOnAddress)
	return settings
}

// vanillaInterfaceFilter keeps the interface named name when interfaces lists it and libwebrtc
// gathers on it. Callers pass anet.Interfaces, which pion also enumerates with, because Android
// denies the netlink request behind net.InterfaceByName.
func vanillaInterfaceFilter(interfaces func() ([]net.Interface, error)) func(name string) bool {
	return func(name string) bool {
		ifaces, err := interfaces()
		return err == nil && slices.ContainsFunc(ifaces, func(iface net.Interface) bool {
			return iface.Name == name && vanillaGathersOnInterface(iface)
		})
	}
}

// vanillaGathersOnInterface reports whether libwebrtc gathers on iface: it must be running, which
// excludes bridges and tunnels with no carrier, and must not be a VMware or VirtualBox host adapter.
func vanillaGathersOnInterface(iface net.Interface) bool {
	if iface.Flags&net.FlagRunning == 0 {
		return false
	}
	for _, prefix := range []string{"vmnet", "vnic", "vboxnet"} {
		if strings.HasPrefix(iface.Name, prefix) {
			return false
		}
	}
	return true
}

// vanillaGathersOnAddress reports whether libwebrtc gathers on ip. It skips IPv4 addresses in
// 0.0.0.0/8 and IPv6 addresses whose interface identifier is derived from a MAC address (EUI-64,
// universal bit set and ff:fe in the middle), which it uses only when allowed explicitly.
func vanillaGathersOnAddress(ip net.IP) bool {
	if v4 := ip.To4(); v4 != nil {
		return v4[0] != 0
	}
	return ip[8]&0x02 == 0 || ip[11] != 0xff || ip[12] != 0xfe
}

// netherNetAPI is the WebRTC API for NetherNet connections to remote servers and friends.
func netherNetAPI() *webrtc.API {
	return webrtc.NewAPI(webrtc.WithSettingEngine(netherNetSettings()))
}

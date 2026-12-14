package proxy

import (
	"net"
	"strings"

	"github.com/pion/webrtc/v4"
)

// vanillaSCTPReceiveWindow is the SCTP receive buffer of vanilla's NetherNet transport: libwebrtc's
// DcSctpTransport leaves dcsctp's max_receiver_window_buffer_size at its 5 MiB default. A receiver
// completes only messages that fit its buffer. With pion's 1 MiB default, one larger SCTP message
// from a server, which vanilla receives, stalls the connection with the association still open.
const vanillaSCTPReceiveWindow = 5 << 20

// vanillaIgnoredInterfacePrefixes name the VMware and VirtualBox host adapters that libwebrtc's
// BasicNetworkManager never gathers candidates on.
var vanillaIgnoredInterfacePrefixes = []string{"vmnet", "vnic", "vboxnet"}

// netherNetSettings is the WebRTC configuration shared by every NetherNet connection the core makes.
// It gathers host candidates only where vanilla's libwebrtc does: an offer that also lists every
// stopped bridge and hardware-derived IPv6 address of a busy host goes unanswered by some servers.
func netherNetSettings() webrtc.SettingEngine {
	var settings webrtc.SettingEngine
	settings.SetSCTPMaxReceiveBufferSize(vanillaSCTPReceiveWindow)
	settings.SetInterfaceFilter(func(name string) bool {
		iface, err := net.InterfaceByName(name)
		return err == nil && vanillaGathersOnInterface(*iface)
	})
	settings.SetIPFilter(vanillaGathersOnAddress)
	return settings
}

// vanillaGathersOnInterface reports whether libwebrtc gathers on iface: it must be running, which
// excludes bridges and tunnels with no carrier, and must not be a VMware or VirtualBox host adapter.
func vanillaGathersOnInterface(iface net.Interface) bool {
	if iface.Flags&net.FlagRunning == 0 {
		return false
	}
	for _, prefix := range vanillaIgnoredInterfacePrefixes {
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
	if ip = ip.To16(); ip == nil {
		return false
	}
	return ip[8]&0x02 == 0 || ip[11] != 0xff || ip[12] != 0xfe
}

// netherNetAPI is the WebRTC API for NetherNet connections to remote servers and friends.
func netherNetAPI() *webrtc.API {
	return webrtc.NewAPI(webrtc.WithSettingEngine(netherNetSettings()))
}

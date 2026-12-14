package proxy

import (
	"net"
	"testing"
)

func TestNetherNetGathersOnlyOnInterfacesVanillaUses(t *testing.T) {
	running := net.FlagUp | net.FlagRunning
	cases := []struct {
		iface net.Interface
		want  bool
	}{
		{net.Interface{Name: "en0", Flags: running}, true},
		{net.Interface{Name: "virbr0", Flags: running}, true},
		{net.Interface{Name: "br-lan", Flags: net.FlagUp}, false},
		{net.Interface{Name: "vmnet8", Flags: running}, false},
		{net.Interface{Name: "vnic0", Flags: running}, false},
		{net.Interface{Name: "vboxnet0", Flags: running}, false},
	}
	for _, c := range cases {
		if got := vanillaGathersOnInterface(c.iface); got != c.want {
			t.Errorf("interface %s with flags %v: gathers %v, want %v", c.iface.Name, c.iface.Flags, got, c.want)
		}
	}
}

func TestNetherNetGathersOnlyOnAddressesVanillaUses(t *testing.T) {
	cases := map[string]bool{
		"192.168.1.20":                  true,
		"10.0.0.1":                      true,
		"0.1.2.3":                       false,
		"2001:db8::1":                   true,
		"fd00:1:2:3::1":                 true,
		"2001:db8::1e4a:3bff:fe11:2233": false,
		"fd00::365a:60ff:febf:b87a":     false,
		"2001:db8::3c4a:3bfe:fe11:2233": true,
		"2001:db8::184a:3bff:fe11:2233": true,
	}
	for address, want := range cases {
		if got := vanillaGathersOnAddress(net.ParseIP(address)); got != want {
			t.Errorf("address %s: gathers %v, want %v", address, got, want)
		}
	}
}

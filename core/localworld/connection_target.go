package localworld

import "github.com/hashimthearab/rust-mcbe/core/internal/bridgecontract"

// Transport identifies the local server's version-matched connection protocol.
type Transport string

const (
	TransportNetherNetHTTP Transport = bridgecontract.TransportNetherNet
	TransportNetherNetLAN  Transport = bridgecontract.TransportNetherNetLan
)

// ConnectionTarget keeps the server address and its transport together.
type ConnectionTarget struct {
	Address    string    `json:"address"`
	Transport  Transport `json:"transport"`
	LANAddress string    `json:"lan_address,omitempty"`
	LevelName  string    `json:"level_name,omitempty"` // selected BDS level ID, used to match its LAN advertisement
	// LoopbackOnly promises that the server's answer names a loopback candidate. A container's does not.
	LoopbackOnly bool `json:"-"`
}

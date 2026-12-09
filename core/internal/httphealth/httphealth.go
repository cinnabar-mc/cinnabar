// Package httphealth makes http.DefaultTransport notice dead HTTP/2 connections. Without it, one
// left behind by a network change, such as unplugging Ethernet, keeps serving requests that can
// only time out. Import it for its side effect, before anything wraps or uses the transport.
package httphealth

import (
	"net/http"
	"time"
)

const (
	// quietBeforePing is how long a connection may receive nothing before it is pinged.
	quietBeforePing = 10 * time.Second
	// pingTimeout is how long the reply may take before the connection is closed.
	pingTimeout = 10 * time.Second
)

// init must run before anything clones or wraps http.DefaultTransport; each new HTTP/2 connection
// reads these settings when it is created.
func init() {
	http.DefaultTransport.(*http.Transport).HTTP2 = &http.HTTP2Config{
		SendPingTimeout: quietBeforePing,
		PingTimeout:     pingTimeout,
	}
}

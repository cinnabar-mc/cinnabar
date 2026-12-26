package proxy

import (
	"time"

	"github.com/df-mc/go-nethernet"
	"github.com/pion/webrtc/v5"
)

// iceCheckInterval is how often a dial checks the server's candidates until one is selected. pion
// selects a pair that answered only in its next round, so with its default 200 ms rounds every join
// waits that long however close the server is.
const iceCheckInterval = 20 * time.Millisecond

// pion's defaults: it gives up on a candidate pair once pionMaxBindingRequests+1 rounds went unanswered.
const (
	pionCheckInterval      = 200 * time.Millisecond
	pionMaxBindingRequests = 7
)

// iceMaxBindingRequests lets a silent pair live as long as it does with pion's defaults. The limit
// counts rounds, so shorter ones alone would stop checking a server whose first answers are late or lost.
const iceMaxBindingRequests = uint16((pionMaxBindingRequests + 1) * pionCheckInterval / iceCheckInterval)

// dialSettings returns go-nethernet's settings for a connection that Cinnabar dials.
func dialSettings() webrtc.SettingEngine {
	settings := nethernet.NewSettingEngine()
	settings.SetICECheckInterval(iceCheckInterval)
	settings.SetICEMaxBindingRequests(iceMaxBindingRequests)
	return settings
}

// dialAPI returns the API of a dialer that needs nothing beyond dialSettings.
func dialAPI() *webrtc.API {
	return webrtc.NewAPI(webrtc.WithSettingEngine(dialSettings()))
}

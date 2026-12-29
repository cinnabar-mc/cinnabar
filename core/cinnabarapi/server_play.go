package cinnabarapi

import "encoding/json"

// played is the directory server the API holds for a session; the zero value is none.
type played struct {
	server string
	placed bool
}

// played returns what the API may know: nothing while the player is hidden.
func (c Config) played() played {
	if !c.Visible || c.Server == "" {
		return played{}
	}
	return played{server: c.Server, placed: c.Placed}
}

// markDirty asks the writer to compare what the server holds with the configuration.
func (s *session) markDirty() {
	select {
	case s.dirty <- struct{}{}:
	default:
	}
}

// playPayload returns the frame that moves the server to config's play, or nil if it is there.
func (s *session) playPayload(config Config) []byte {
	next := config.played()
	if next == s.played {
		return nil
	}
	s.played = next
	message := serverPlayMessage{Type: typeServerPlay, Placed: next.placed}
	if next.server != "" {
		message.Server = &next.server
	}
	payload, _ := json.Marshal(message)
	return payload
}

// Package policy builds the messages a server sends to turn off Cinnabar client
// features, mod modules and mods for a player.
//
// Every message is a complete snapshot that replaces the one before it. A policy can
// only disable things; an empty policy lifts every restriction the server set.
package policy

import (
	"encoding/json"
	"fmt"
	"regexp"
	"sync"
	"unicode/utf8"
)

const (
	// Channel is the ScriptMessage identifier that carries policies.
	Channel = "cinnabar:policy/v1"
	// MaxPayloadBytes bounds an encoded policy.
	MaxPayloadBytes = 16 << 10
	// MaxReasonBytes bounds Policy.Reason in UTF-8 bytes.
	MaxReasonBytes = 256
)

var validID = regexp.MustCompile(`^[A-Za-z0-9_.:-]{1,128}$`)

// Policy is everything the server disables for one player. The zero value disables
// nothing. IDs are 1 to 128 characters from A-Z, a-z, 0-9, '_', '.', ':' and '-'.
type Policy struct {
	// DisabledFeatures lists client feature IDs, such as "cinnabar:freelook".
	DisabledFeatures []string `json:"disabled_features,omitempty"`
	// DisabledModules maps a mod ID to the local IDs of its disabled modules.
	// Mods with no modules listed are left out of the message.
	DisabledModules map[string][]string `json:"disabled_modules,omitempty"`
	// DisabledMods lists the IDs of mods to disable entirely.
	DisabledMods []string `json:"disabled_mods,omitempty"`
	// Reason is optional plain text of at most MaxReasonBytes bytes.
	Reason string `json:"reason,omitempty"`
}

// encode returns the Channel payload for p, or an error if p breaks a wire limit.
func encode(revision uint64, p Policy) ([]byte, error) {
	ids := append(append([]string{}, p.DisabledFeatures...), p.DisabledMods...)
	modules := make(map[string][]string, len(p.DisabledModules))
	for mod, moduleIDs := range p.DisabledModules {
		ids = append(append(ids, mod), moduleIDs...)
		if len(moduleIDs) > 0 {
			modules[mod] = moduleIDs
		}
	}
	p.DisabledModules = modules
	for _, id := range ids {
		if !validID.MatchString(id) {
			return nil, fmt.Errorf("policy: ID %q is not 1 to 128 characters from A-Z a-z 0-9 _ . : -", id)
		}
	}
	if len(p.Reason) > MaxReasonBytes || !utf8.ValidString(p.Reason) {
		return nil, fmt.Errorf("policy: reason is not valid UTF-8 of at most %d bytes", MaxReasonBytes)
	}
	payload, err := json.Marshal(struct {
		Revision uint64 `json:"revision"`
		Policy
	}{revision, p})
	if err != nil {
		return nil, err
	}
	if len(payload) > MaxPayloadBytes {
		return nil, fmt.Errorf("policy: payload is %d bytes, limit %d", len(payload), MaxPayloadBytes)
	}
	return payload, nil
}

// Sender numbers and sends the policies of one client connection. Create one per
// connection and keep it until that connection closes. It is safe for concurrent use.
type Sender struct {
	mu       sync.Mutex
	revision uint64
	write    func(channel string, payload []byte) error
}

// NewSender returns a Sender that passes each message to write, which must send it to
// the client as a ScriptMessage with channel as its identifier and payload as its data.
// Calls to write are serialized; write must not call back into the Sender.
func NewSender(write func(channel string, payload []byte) error) *Sender {
	return &Sender{write: write}
}

// Send replaces the client's current policy with p. An invalid policy is not written.
// A nil error means write accepted the message, not that the client applied it.
func (s *Sender) Send(p Policy) error {
	s.mu.Lock()
	defer s.mu.Unlock()
	payload, err := encode(s.revision+1, p)
	if err != nil {
		return err
	}
	// A failed write may still have reached the client, so its revision is never reused.
	s.revision++
	return s.write(Channel, payload)
}

// Clear lifts every restriction set through this channel by sending an empty policy.
func (s *Sender) Clear() error {
	return s.Send(Policy{})
}

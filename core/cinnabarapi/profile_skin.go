package cinnabarapi

import (
	"bytes"
	"encoding/base64"
	"encoding/json"
	"strings"

	"github.com/hashimthearab/rust-mcbe/core/internal/bridgecontract"
)

const (
	maxProfileSkinBase64 = 14000
	maxProfileSkinBytes  = bridgecontract.CinnabarProfileSkinMaxBytes
)

type profileSkinMessage struct {
	Type string `json:"type"`
	bridgecontract.CinnabarProfileSkin
}

// ValidProfileSkin checks the API envelope before a local image can reach the writer.
func ValidProfileSkin(skin bridgecontract.CinnabarProfileSkin) bool {
	encoded := skin.PNGBase64
	if len(encoded) == 0 || len(encoded) > maxProfileSkinBase64 || strings.ContainsAny(encoded, "\r\n") {
		return false
	}
	png, err := base64.StdEncoding.Strict().DecodeString(encoded)
	return err == nil && len(png) <= maxProfileSkinBytes && bytes.HasPrefix(png, []byte("\x89PNG\r\n\x1a\n"))
}

// SetProfileSkin retains the latest selection across disconnected and hidden sessions.
func (c *Client) SetProfileSkin(skin bridgecontract.CinnabarProfileSkin) {
	if !ValidProfileSkin(skin) {
		return
	}
	c.mu.Lock()
	defer c.mu.Unlock()
	if c.profileSkin == skin {
		return
	}
	c.profileSkin = skin
	if c.live != nil {
		c.queueProfileSkin(c.live)
	}
}

// queueProfileSkin wakes the writer once for outstanding changes. Caller holds c.mu.
func (c *Client) queueProfileSkin(s *session) {
	if c.config.Visible && c.profileSkin.PNGBase64 != "" {
		select {
		case s.skinDirty <- struct{}{}:
		default:
		}
	}
}

// profileSkinPayload runs on the writer after the server has seen the visibility announcement.
func (c *Client) profileSkinPayload(s *session) []byte {
	c.mu.Lock()
	skin, visible := c.profileSkin, c.config.Visible
	c.mu.Unlock()
	if !s.visible || !visible || s.skinSent == skin {
		return nil
	}
	s.skinSent = skin
	payload, _ := json.Marshal(profileSkinMessage{Type: typeProfileSkin, CinnabarProfileSkin: skin})
	return payload
}

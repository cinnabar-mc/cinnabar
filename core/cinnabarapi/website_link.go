package cinnabarapi

import (
	"encoding/json"
	"regexp"
	"time"
)

var linkCode = regexp.MustCompile(`(?i)^[a-hj-np-z2-9]{4}[- ]?[a-hj-np-z2-9]{4}$`)

// LinkWebsite redeems a single code on the current socket. The service derives identity from the socket alone.
func (c *Client) LinkWebsite(xuid, code string) string {
	if !ValidXUID(xuid) || !linkCode.MatchString(code) {
		return "invalid"
	}
	body, _ := json.Marshal(struct {
		Type string `json:"type"`
		Code string `json:"code"`
	}{"account_link", code})
	c.mu.Lock()
	s := c.live
	if s == nil || s.ownershipXUID != xuid || s.linkReply != nil {
		c.mu.Unlock()
		return "unavailable"
	}
	reply := make(chan string, 1)
	select {
	case s.out <- body:
		s.linkReply = reply
		c.mu.Unlock()
	default:
		c.mu.Unlock()
		return "unavailable"
	}
	select {
	case status := <-reply:
		return status
	case <-s.closed:
		return "unavailable"
	case <-time.After(10 * time.Second):
		// A reply carries no request ID. Never recycle this slot on the same socket after timing out.
		_ = s.conn.CloseNow()
		return "unavailable"
	}
}

// answerLink accepts only a confirmed link or a documented failure for this session.
func (c *Client) answerLink(s *session, msg inbound) {
	c.mu.Lock()
	defer c.mu.Unlock()
	if s.linkReply == nil {
		return
	}
	status := "unavailable"
	if msg.OK && msg.Account != nil && msg.Error == "" {
		status = "linked"
	} else if !msg.OK {
		switch msg.Error {
		case "expired", "invalid", "already_linked", "rate_limited":
			status = msg.Error
		}
	}
	s.linkReply <- status
	s.linkReply = nil
}

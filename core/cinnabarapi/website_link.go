package cinnabarapi

import (
	"context"
	"encoding/json"
	"regexp"
	"strings"
	"time"
	"unicode"
	"unicode/utf8"

	"golang.org/x/text/cases"
	"golang.org/x/text/language"
)

const maxLinkCodeChars = 64 // AccountLink.code in the pinned API schema.

var canonicalLinkCode = regexp.MustCompile(`^[A-HJ-NP-Z2-9]{8}$`)

// validLinkCode checks whether the server can normalize the input to an issued code.
func validLinkCode(code string) bool {
	if utf8.RuneCountInString(code) > maxLinkCodeChars {
		return false
	}
	canonical := strings.Map(func(r rune) rune {
		// JavaScript's \s includes a BOM and excludes NEL, unlike unicode.IsSpace.
		if r == '-' || r == '\uFEFF' || (unicode.IsSpace(r) && r != '\u0085') {
			return -1
		}
		return r
	}, cases.Upper(language.Und).String(code))
	return canonicalLinkCode.MatchString(canonical)
}

// LinkWebsite redeems a code on the current socket while signIn authorizes its account.
func (c *Client) LinkWebsite(signIn context.Context, xuid, code string) string {
	if !ValidXUID(xuid) || !validLinkCode(code) {
		return "invalid"
	}
	body, _ := json.Marshal(struct {
		Type string `json:"type"`
		Code string `json:"code"`
	}{"account_link", code})
	c.mu.Lock()
	s := c.live
	if signIn.Err() != nil || s == nil || s.ownershipXUID != xuid || s.linkReply != nil {
		c.mu.Unlock()
		return "unavailable"
	}
	reply := make(chan string, 1)
	select {
	case s.out <- outgoingFrame{payload: body, signIn: signIn}:
		s.linkReply = reply
		c.mu.Unlock()
	default:
		c.mu.Unlock()
		return "unavailable"
	}
	select {
	case status := <-reply:
		if signIn.Err() != nil {
			return "unavailable"
		}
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
	status := "unavailable"
	if msg.OK && msg.Account != nil && msg.Error == "" {
		status = "linked"
	} else if !msg.OK {
		switch msg.Error {
		case "expired", "invalid", "already_linked", "rate_limited":
			status = msg.Error
		}
	}
	c.finishLink(s, status)
}

// finishLink releases the outstanding request slot on this socket.
func (c *Client) finishLink(s *session, status string) {
	c.mu.Lock()
	defer c.mu.Unlock()
	if s.linkReply != nil {
		s.linkReply <- status
		s.linkReply = nil
	}
}

package control

import (
	"context"
	"crypto/aes"
	"crypto/cipher"
	"encoding/base64"
	"encoding/binary"
	"encoding/json"
	"net"
	"os"
	"runtime"

	"github.com/hashimthearab/rust-mcbe/core/internal/bridgecontract"
)

// linkChannel protects both directions of a Windows link RPC. The key is
// specific to this account core and is never sent over the control socket.
type linkChannel struct {
	required bool
	cipher   cipher.AEAD
	last     uint64 // guarded by Server.mu
}

// takeLinkChannel consumes the launcher key before starting any other children.
func takeLinkChannel() linkChannel {
	const name = "CINNABAR_LAUNCHER_LINK_KEY"
	raw, present := os.LookupEnv(name)
	_ = os.Unsetenv(name)
	channel := linkChannel{required: runtime.GOOS == "windows" || present}
	if key, err := base64.StdEncoding.DecodeString(raw); err == nil && len(key) == 32 {
		if block, err := aes.NewCipher(key); err == nil {
			channel.cipher, _ = cipher.NewGCM(block)
		}
	}
	return channel
}

// openLink authenticates before advancing the sequence. Requests and replies
// have separate nonce spaces, and a sequence can produce at most one reply.
func (server *Server) openLink(raw []byte) ([]byte, []byte, bool) {
	if !server.links.required {
		return raw, nil, true
	}
	var frame struct {
		Seq    uint64 `json:"seq"`
		Sealed []byte `json:"sealed"`
	}
	a := server.links.cipher
	if a == nil || !decodeStrict(raw, &frame) {
		return nil, nil, false
	}
	nonce := make([]byte, a.NonceSize())
	binary.BigEndian.PutUint64(nonce[4:], frame.Seq)
	cleartext, err := a.Open(nil, nonce, frame.Sealed, nil)
	if err != nil {
		return nil, nil, false
	}
	server.mu.Lock()
	defer server.mu.Unlock()
	if frame.Seq <= server.links.last {
		return nil, nil, false
	}
	server.links.last = frame.Seq
	nonce[0] = 1
	return cleartext, nonce, true
}

// serveWebsiteLink fences the caller's expected identity against the current signed-in account.
func (server *Server) serveWebsiteLink(conn net.Conn, id uint64, raw json.RawMessage) error {
	reply := responseWriter{server: server, conn: conn, id: id}
	body, nonce, ok := server.openLink(raw)
	if !ok {
		return reply.invalid()
	}
	var params struct {
		XUID string `json:"xuid"`
		Code string `json:"code"`
	}
	if !decodeStrict(body, &params) || params.XUID == "" || params.Code == "" {
		return reply.invalid()
	}
	status := "unavailable"
	signIn := server.store.signInContext(params.XUID)
	if api, ok := server.cinnabarAPI().(interface {
		LinkWebsite(context.Context, string, string) string
	}); ok && signIn != nil {
		status = api.LinkWebsite(signIn, params.XUID, params.Code)
	}
	if nonce != nil {
		return reply.ok(struct {
			SchemaVersion uint32 `json:"schema_version"`
			Sealed        []byte `json:"sealed"`
		}{bridgecontract.ControlSchemaVersion, server.links.cipher.Seal(nil, nonce, []byte(status), nil)})
	}
	return reply.ok(struct {
		SchemaVersion uint32 `json:"schema_version"`
		Status        string `json:"status"`
	}{bridgecontract.ControlSchemaVersion, status})
}

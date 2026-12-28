package control

import (
	"context"
	"crypto/subtle"
	"encoding/json"
	"net"
	"os"
	"runtime"

	"github.com/hashimthearab/rust-mcbe/core/internal/bridgecontract"
)

// takeLauncherLinkKey keeps the launcher's process-local key out of future child environments.
func takeLauncherLinkKey() string {
	const name = "CINNABAR_LAUNCHER_LINK_KEY"
	key := os.Getenv(name)
	_ = os.Unsetenv(name)
	return key
}

// linkAuthorized requires launcher proof on Windows, where control uses loopback TCP.
// Other platforms protect the local socket with filesystem permissions.
func linkAuthorized(windows bool, expected, presented string) bool {
	if !windows && expected == "" {
		return presented == ""
	}
	return len(expected) == 32 && subtle.ConstantTimeCompare([]byte(expected), []byte(presented)) == 1
}

// serveWebsiteLink fences the caller's expected identity against the current signed-in account.
func (server *Server) serveWebsiteLink(conn net.Conn, id uint64, raw json.RawMessage) error {
	reply := responseWriter{server: server, conn: conn, id: id}
	var params struct {
		LauncherKey string `json:"launcher_key"`
		XUID        string `json:"xuid"`
		Code        string `json:"code"`
	}
	if !decodeStrict(raw, &params) || params.XUID == "" || params.Code == "" {
		return reply.invalid()
	}
	if !linkAuthorized(runtime.GOOS == "windows", server.linkKey, params.LauncherKey) {
		return reply.invalid()
	}
	status := "unavailable"
	signIn := server.store.signInContext(params.XUID)
	if api, ok := server.cinnabarAPI().(interface {
		LinkWebsite(context.Context, string, string) string
	}); ok && signIn != nil {
		status = api.LinkWebsite(signIn, params.XUID, params.Code)
	}
	return reply.ok(struct {
		SchemaVersion uint32 `json:"schema_version"`
		Status        string `json:"status"`
	}{bridgecontract.ControlSchemaVersion, status})
}

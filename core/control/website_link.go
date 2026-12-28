package control

import (
	"encoding/json"
	"net"

	"github.com/hashimthearab/rust-mcbe/core/internal/bridgecontract"
)

// serveWebsiteLink fences the caller's expected identity against the current signed-in account.
func (server *Server) serveWebsiteLink(conn net.Conn, id uint64, raw json.RawMessage) error {
	reply := responseWriter{server: server, conn: conn, id: id}
	var params struct {
		XUID string `json:"xuid"`
		Code string `json:"code"`
	}
	if !decodeStrict(raw, &params) || params.XUID == "" || params.Code == "" {
		return reply.invalid()
	}
	status := "unavailable"
	auth := server.store.Auth()
	if api, ok := server.cinnabarAPI().(interface{ LinkWebsite(string, string) string }); ok && auth.State == AuthSignedIn && auth.XUID == params.XUID {
		status = api.LinkWebsite(params.XUID, params.Code)
	}
	return reply.ok(struct {
		SchemaVersion uint32 `json:"schema_version"`
		Status        string `json:"status"`
	}{bridgecontract.ControlSchemaVersion, status})
}

package control

import (
	"context"
	"encoding/json"

	"github.com/hashimthearab/rust-mcbe/core/internal/bridgecontract"
)

const (
	methodWorldInvites       = bridgecontract.MethodWorldInvites
	methodDismissWorldInvite = bridgecontract.MethodDismissWorldInvite
)

// WorldInviteServices reads and answers the account's incoming Xbox world invites; a Services
// value may implement it.
type WorldInviteServices interface {
	// ListWorldInvites returns live invites, newest first.
	ListWorldInvites(ctx context.Context) ([]bridgecontract.WorldInvite, error)
	DismissWorldInvite(ctx context.Context, id string) error
}

type worldInvitesResultV1 struct {
	SchemaVersion uint32                       `json:"schema_version"`
	Invites       []bridgecontract.WorldInvite `json:"invites"`
}

// worldInviteResult answers either method, dropping the oldest invites until a list fits one frame.
func worldInviteResult(ctx context.Context, services WorldInviteServices, method string, raw json.RawMessage) (any, error) {
	if method == methodDismissWorldInvite {
		var params struct {
			ID *string `json:"id"`
		}
		if !decodeParams(raw, &params) || params.ID == nil {
			return nil, errInvalidParams
		}
		return emptyResultV1{SchemaVersion: bridgecontract.ControlSchemaVersion}, services.DismissWorldInvite(ctx, *params.ID)
	}
	if len(raw) != 0 {
		return nil, errInvalidParams
	}
	invites, err := services.ListWorldInvites(ctx)
	result := worldInvitesResultV1{SchemaVersion: bridgecontract.ControlSchemaVersion, Invites: invites}
	if result.Invites == nil {
		result.Invites = []bridgecontract.WorldInvite{}
	}
	for len(result.Invites) > 0 && encodedLen(result) > frameBudget {
		result.Invites = result.Invites[:len(result.Invites)-1]
	}
	return result, err
}

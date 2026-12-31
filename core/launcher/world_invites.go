package launcher

import (
	"context"

	"github.com/hashimthearab/rust-mcbe/core/catalog"
	"github.com/hashimthearab/rust-mcbe/core/control"
	"github.com/hashimthearab/rust-mcbe/core/internal/bridgecontract"
)

// ListWorldInvites lists the active account's incoming world invites, discarding them if the account
// ended while the request ran.
func (s *Service) ListWorldInvites(ctx context.Context) ([]bridgecontract.WorldInvite, error) {
	src, err := s.source()
	if err != nil {
		return nil, err
	}
	invites, err := s.cfg.WorldInvites(ctx, src)
	if err != nil {
		return nil, err
	}
	if _, err := s.source(); err != nil {
		return nil, err
	}
	return invites, nil
}

// DismissWorldInvite dismisses one of the active account's invites; one already gone is no error.
func (s *Service) DismissWorldInvite(ctx context.Context, id string) error {
	src, err := s.source()
	if err != nil {
		return err
	}
	if !catalog.ValidWorldInviteID(id) {
		return control.ErrInvalidTarget
	}
	if err := s.cfg.DismissWorldInvite(ctx, src, id); err != nil {
		return err
	}
	_, err = s.source()
	return err
}

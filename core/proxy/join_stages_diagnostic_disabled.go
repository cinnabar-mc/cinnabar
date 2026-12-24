//go:build !joinprofile

package proxy

import (
	"context"
	"log/slog"

	"github.com/sandertv/gophertunnel/minecraft"
)

// withDiagnosticJoinStages leaves shipping packet observers unchanged.
func withDiagnosticJoinStages(_ context.Context, d minecraft.Dialer, _ *slog.Logger) minecraft.Dialer {
	return d
}

// withDiagnosticDialStages leaves shipping networks unchanged.
func withDiagnosticDialStages(_ context.Context, network minecraft.Network, _ minecraft.Dialer) minecraft.Network {
	return network
}

package proxy

import (
	"bytes"
	"log/slog"
	"strings"
	"testing"

	"github.com/sandertv/gophertunnel/minecraft"
)

func TestAcquisitionBudgetUsesArchiveSizeForSmallerChunkTransfers(t *testing.T) {
	var logs bytes.Buffer
	info := packInfos(400)
	budget, _ := observedBudget(t, info)
	logger := slog.New(slog.NewTextHandler(&logs, nil))
	dialer := withResourcePackAcquisitionBudget(minecraft.Dialer{
		ErrorLog: secretSafeResourcePackLogger(logger),
	}, budget)
	offer := info.TexturePacks[0]
	const archiveSize uint64 = 175
	progress := minecraft.ResourcePackEvent{Source: minecraft.ResourcePackSourceChunks, UUID: offer.UUID, Version: offer.Version, Size: archiveSize}
	var report ConnectProgress
	budget.onProgress = func(p ConnectProgress) { report = p }
	for _, kind := range []minecraft.ResourcePackEventKind{minecraft.ResourcePackStarted, minecraft.ResourcePackReceived, minecraft.ResourcePackFinished} {
		progress.Kind = kind
		dialer.ResourcePackProgress(progress)
	}
	if report.TotalBytes != archiveSize || report.ReceivedBytes != archiveSize || report.PacksDone != 1 {
		t.Fatalf("archive progress = %+v", report)
	}

	log := dialer.ErrorLog.With("src", "dialer")
	log.Warn(packSizeCorrection, "packs_info_size", offer.Size, "data_info_size", archiveSize)
	if logs.Len() != 0 {
		t.Fatalf("ordinary archive size reduction raised a warning: %s", logs.String())
	}
	log.Warn(packSizeCorrection, "packs_info_size", archiveSize, "data_info_size", offer.Size)
	log.Warn("invalid chunk")
	if strings.Count(logs.String(), "level=WARN") != 2 {
		t.Fatalf("lost unrelated warnings: %s", logs.String())
	}
}

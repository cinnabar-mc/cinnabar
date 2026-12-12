package main

import (
	"crypto/sha256"
	"encoding/binary"
	"encoding/json"
	"errors"
	"fmt"
	"math"
	"os"
	"path/filepath"
	"sort"
	"strings"
	"unicode/utf8"

	shared "github.com/cinnabar-mc/protocolgen/generated/data"
	sharedbiome "github.com/cinnabar-mc/protocolgen/generated/data/biome"
)

const (
	v2259RetailBiomeCount = 90
	v2259BiomeAllowSHA256 = "9a19a1f2632037e49b35db78866a8347b1e98df2b85ebf37a478ca0874c3e8f1"
)

type v2259BiomeProjectionStats struct {
	SourceCount        int
	IgnoredCount       int
	IgnoredFingerprint string
}

type v2259BiomeProjectionManifest struct {
	Schema      string                      `json:"schema"`
	GameVersion string                      `json:"game_version"`
	Protocol    uint32                      `json:"protocol"`
	Sources     v2259BiomeProjectionSources `json:"sources"`
	Allowlist   v2259BiomeProjectionAllow   `json:"allowlist"`
	Projection  v2259BiomeProjectionSummary `json:"projection"`
	Output      v2259BiomeProjectionOutput  `json:"output"`
}

type v2259BiomeProjectionSources struct {
	SharedCatalog v2259BiomeCatalogSource `json:"shared_catalog"`
}

type v2259BiomeCatalogSource struct {
	Module           string `json:"module"`
	SourceLockSHA256 string `json:"source_lock_sha256"`
	BiomeCount       int    `json:"biome_count"`
}

type v2259BiomeProjectionAllow struct {
	Path   string `json:"path"`
	SHA256 string `json:"sha256"`
	Count  int    `json:"count"`
}

type v2259BiomeProjectionSummary struct {
	Retained           int    `json:"retained"`
	IgnoredCount       int    `json:"ignored_count"`
	IgnoredFingerprint string `json:"ignored_fingerprint"`
}

type v2259BiomeProjectionOutput struct {
	Format string `json:"format"`
	Path   string `json:"path"`
	SHA256 string `json:"sha256"`
}

// parseV2259BiomeAllowlist accepts only the reviewed, sorted retail name set.
func parseV2259BiomeAllowlist(data []byte) (map[string]struct{}, error) {
	if digest := fmt.Sprintf("%x", sha256.Sum256(data)); digest != v2259BiomeAllowSHA256 {
		return nil, fmt.Errorf("v2259 biome allowlist SHA-256 %s does not match pinned identity", digest)
	}
	lines := strings.Split(strings.TrimSuffix(string(data), "\n"), "\n")
	if len(lines) != v2259RetailBiomeCount {
		return nil, fmt.Errorf("v2259 biome allowlist contains %d names, want %d", len(lines), v2259RetailBiomeCount)
	}
	allowed := make(map[string]struct{}, len(lines))
	previous := ""
	for index, raw := range lines {
		name := strings.TrimSuffix(raw, "\r")
		if !strings.HasPrefix(name, "minecraft:") || len(name) > maxBiomeNameBytes || (index != 0 && name <= previous) {
			return nil, fmt.Errorf("v2259 biome allowlist is invalid at entry %d", index)
		}
		allowed[name] = struct{}{}
		previous = name
	}
	return allowed, nil
}

// readV2259BiomeAllowlist loads the local admission policy without changing shared facts.
func readV2259BiomeAllowlist(path string) (map[string]struct{}, error) {
	data, err := os.ReadFile(path)
	if err != nil {
		return nil, fmt.Errorf("read v2259 biome allowlist: %w", err)
	}
	return parseV2259BiomeAllowlist(data)
}

// projectV2259BiomeRecords keeps allowlisted shared IDs and fingerprints excluded records.
func projectV2259BiomeRecords(source []sharedbiome.Biome, allowed map[string]struct{}) ([]BiomeRecord, v2259BiomeProjectionStats, error) {
	stats := v2259BiomeProjectionStats{SourceCount: len(source)}
	if len(source) > maxBiomeRecordCount || len(allowed) != v2259RetailBiomeCount {
		return nil, stats, errors.New("v2259 biome source or allowlist count is outside the carrier scope")
	}
	retained := make([]BiomeRecord, 0, len(allowed))
	ignored := make([]BiomeRecord, 0)
	seenIDs := make(map[int32]struct{}, len(source))
	seenNames := make(map[string]struct{}, len(source))
	for _, definition := range source {
		if !definition.HasID || definition.ID < 0 || definition.ID > math.MaxUint16 {
			return nil, stats, fmt.Errorf("shared biome %q has no valid uint16 ID", definition.Name)
		}
		if !strings.HasPrefix(definition.Name, "minecraft:") || len(definition.Name) > maxBiomeNameBytes || !utf8.ValidString(definition.Name) {
			return nil, stats, fmt.Errorf("shared biome ID %d has an invalid name", definition.ID)
		}
		if _, exists := seenIDs[definition.ID]; exists {
			return nil, stats, fmt.Errorf("duplicate shared biome ID %d", definition.ID)
		}
		if _, exists := seenNames[definition.Name]; exists {
			return nil, stats, fmt.Errorf("duplicate shared biome name %q", definition.Name)
		}
		seenIDs[definition.ID], seenNames[definition.Name] = struct{}{}, struct{}{}
		record := BiomeRecord{ID: uint32(definition.ID), Name: definition.Name}
		if _, keep := allowed[record.Name]; keep {
			retained = append(retained, record)
		} else {
			ignored = append(ignored, record)
		}
	}
	if len(retained) != len(allowed) {
		return nil, stats, fmt.Errorf("v2259 biome projection is missing %d retained names", len(allowed)-len(retained))
	}
	sort.Slice(retained, func(i, j int) bool { return retained[i].ID < retained[j].ID })
	sort.Slice(ignored, func(i, j int) bool { return ignored[i].ID < ignored[j].ID })
	fingerprint := sha256.New()
	for _, record := range ignored {
		_ = binary.Write(fingerprint, binary.LittleEndian, record.ID)
		_ = binary.Write(fingerprint, binary.LittleEndian, uint16(len(record.Name)))
		_, _ = fingerprint.Write([]byte(record.Name))
	}
	stats.IgnoredCount = len(ignored)
	stats.IgnoredFingerprint = fmt.Sprintf("%x", fingerprint.Sum(nil))
	return retained, stats, nil
}

// encodeV2259BiomeProjection writes the existing binary format and shared source identity.
func encodeV2259BiomeProjection(records []BiomeRecord, stats v2259BiomeProjectionStats) ([]byte, []byte, error) {
	carrier, err := encodeBiomeRegistry(records)
	if err != nil {
		return nil, nil, err
	}
	if len(records) != v2259RetailBiomeCount || stats.IgnoredCount < 0 || stats.SourceCount != len(records)+stats.IgnoredCount || len(stats.IgnoredFingerprint) != 64 {
		return nil, nil, errors.New("v2259 biome projection metadata is incomplete")
	}
	manifest := v2259BiomeProjectionManifest{
		Schema: "cinnabar.biome-projection.v3", GameVersion: shared.MinecraftVersion, Protocol: shared.ProtocolVersion,
		Sources: v2259BiomeProjectionSources{SharedCatalog: v2259BiomeCatalogSource{
			Module: shared.ModulePath, SourceLockSHA256: shared.SourceLockSHA256, BiomeCount: stats.SourceCount,
		}},
		Allowlist:  v2259BiomeProjectionAllow{Path: v2259BiomeAllowlistPath, SHA256: v2259BiomeAllowSHA256, Count: v2259RetailBiomeCount},
		Projection: v2259BiomeProjectionSummary{Retained: len(records), IgnoredCount: stats.IgnoredCount, IgnoredFingerprint: stats.IgnoredFingerprint},
		Output:     v2259BiomeProjectionOutput{Format: biomeRegistryHeader, Path: v2259BiomeOutputPath, SHA256: fmt.Sprintf("%x", sha256.Sum256(carrier))},
	}
	manifestBytes, err := json.MarshalIndent(manifest, "", "  ")
	if err != nil {
		return nil, nil, fmt.Errorf("encode v2259 biome manifest: %w", err)
	}
	return carrier, append(manifestBytes, '\n'), nil
}

// writeV2259BiomeProjection projects shared IDs into Cinnabar's allowlisted biome carrier.
func writeV2259BiomeProjectionOracle(allowlistPath, outputPath, manifestPath string) error {
	if err := validateSharedBiomeTarget(); err != nil {
		return err
	}
	allowed, err := readV2259BiomeAllowlist(allowlistPath)
	if err != nil {
		return err
	}
	projected, stats, err := projectV2259BiomeRecords(sharedbiome.All(), allowed)
	if err != nil {
		return err
	}
	carrier, manifest, err := encodeV2259BiomeProjection(projected, stats)
	if err != nil {
		return err
	}
	for _, path := range []string{outputPath, manifestPath} {
		if err := os.MkdirAll(filepath.Dir(path), 0o755); err != nil {
			return fmt.Errorf("create v2259 biome output directory: %w", err)
		}
	}
	if err := os.WriteFile(outputPath, carrier, 0o644); err != nil {
		return fmt.Errorf("write v2259 biome registry: %w", err)
	}
	shaPath := strings.TrimSuffix(outputPath, filepath.Ext(outputPath)) + ".sha256"
	if err := os.WriteFile(shaPath, []byte(fmt.Sprintf("%x\n", sha256.Sum256(carrier))), 0o644); err != nil {
		return fmt.Errorf("write v2259 biome checksum: %w", err)
	}
	if err := os.WriteFile(manifestPath, manifest, 0o644); err != nil {
		return fmt.Errorf("write v2259 biome manifest: %w", err)
	}
	return nil
}

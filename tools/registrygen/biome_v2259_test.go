package main

import (
	"bytes"
	"os"
	"path/filepath"
	"strings"
	"testing"
)

// TestV2259BiomeSharedCatalogReproducesCarrier checks the full projection without external inputs.
func TestV2259BiomeSharedCatalogReproducesCarrier(t *testing.T) {
	root := filepath.Join("..", "..")
	dir := t.TempDir()
	output := filepath.Join(dir, "biomes.bin")
	manifest := filepath.Join(dir, "biomes.json")
	if err := writeV2259BiomeProjection(filepath.Join(root, v2259BiomeAllowlistPath), output, manifest); err != nil {
		t.Fatal(err)
	}
	for generated, checkedIn := range map[string]string{
		output: filepath.Join(root, v2259BiomeOutputPath),
		strings.TrimSuffix(output, ".bin") + ".sha256": filepath.Join(root, strings.TrimSuffix(v2259BiomeOutputPath, ".bin")+".sha256"),
		manifest: filepath.Join(root, v2259BiomeProjectionPath),
	} {
		got, err := os.ReadFile(generated)
		if err != nil {
			t.Fatal(err)
		}
		want, err := os.ReadFile(checkedIn)
		if err != nil {
			t.Fatal(err)
		}
		// Normalize checkout line endings only for JSON, retaining exact carrier checks.
		if strings.HasSuffix(checkedIn, ".json") {
			want = bytes.ReplaceAll(want, []byte("\r\n"), []byte("\n"))
		}
		if !bytes.Equal(got, want) {
			t.Errorf("shared biome projection differs from %s", checkedIn)
		}
	}
}

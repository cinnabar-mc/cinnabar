package packcache

import (
	"archive/zip"
	"io"
	"path"
	"strings"

	"github.com/df-mc/jsonc"
	"github.com/sandertv/gophertunnel/minecraft"
	"github.com/sandertv/gophertunnel/minecraft/resource"
)

// canonicalVersion expands short versions and drops only build metadata.
// Gophertunnel returns invalid versions unchanged and reduces valid ones to numbers.
func canonicalVersion(text string) string {
	numeric := resource.CanonicalVersion(text)
	if numeric == text {
		return text
	}
	core, _, _ := strings.Cut(strings.TrimSpace(text), "+")
	if _, pre, ok := strings.Cut(core, "-"); ok {
		return numeric + "-" + pre
	}
	return numeric
}

// matches checks the archive's identity before installing or lending its bytes.
// Servers may advertise a different size than the archive they send, so size is not identity.
func matches(key minecraft.ResourcePackCacheKey, pack *resource.Pack) bool {
	if pack == nil || key.UUID != pack.UUID() {
		return false
	}
	version, err := archiveVersion(pack)
	return err == nil && canonicalVersion(key.Version) == version
}

// archiveVersion recovers the prerelease that Pack.Version loses. Read the same
// shallowest, case-sensitive manifest gophertunnel admitted. Pack.ReadFile would
// also match a differently cased sibling that did not pass manifest validation.
func archiveVersion(pack *resource.Pack) (string, error) {
	reader, err := zip.NewReader(pack, int64(pack.Size()))
	if err != nil {
		return "", err
	}
	var manifest *zip.File
	var depth int
	for _, file := range reader.File {
		name := strings.ReplaceAll(file.Name, "\\", "/")
		if path.Base(name) != "manifest.json" || !file.Mode().IsRegular() {
			continue
		}
		if d := strings.Count(name, "/"); manifest == nil || d < depth {
			manifest, depth = file, d
		}
	}
	if manifest == nil {
		return "", zip.ErrFormat
	}
	file, err := manifest.Open()
	if err != nil {
		return "", err
	}
	defer file.Close()
	data, err := io.ReadAll(file)
	if err != nil {
		return "", err
	}
	var root struct {
		Header struct {
			Version any
		}
	}
	if err := jsonc.UnmarshalLenient(data, &root); err != nil {
		return "", err
	}
	if version, ok := root.Header.Version.(string); ok {
		return canonicalVersion(version), nil
	}
	return pack.Version(), nil
}

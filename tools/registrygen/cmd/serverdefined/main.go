// Command serverdefined binds definition-only vanilla blocks to canonical palette ranges.
package main

import (
	"bytes"
	"crypto/sha256"
	"encoding/json"
	"errors"
	"flag"
	"fmt"
	"hash/fnv"
	"os"
	"path/filepath"
	"slices"
	"strings"

	shared "github.com/cinnabar-mc/protocolgen/generated/data"
	sharedblock "github.com/cinnabar-mc/protocolgen/generated/data/block"
	"github.com/cinnabar-mc/protocolgen/generated/data/registry"
	"github.com/sandertv/gophertunnel/minecraft/nbt"
)

type options struct {
	root   string
	states string
	output string
	check  bool
}

type targetManifest struct {
	GameVersion string `json:"game_version"`
	Protocol    int    `json:"wire_protocol"`
	Hashes      struct {
		BlockRegistry string `json:"block_registry"`
	} `json:"hashes"`
	Artifacts struct {
		BlockRegistry string `json:"block_registry"`
	} `json:"artifacts"`
}

type projectionManifest struct {
	GameVersion string `json:"game_version"`
	Protocol    int    `json:"protocol"`
	Source      struct {
		Module           string `json:"module"`
		SourceLockSHA256 string `json:"source_lock_sha256"`
	} `json:"source"`
	Projection struct {
		States int `json:"states"`
	} `json:"projection"`
	Output struct {
		Path   string `json:"path"`
		SHA256 string `json:"sha256"`
	} `json:"output"`
}

type sourceEntry struct {
	name string
	hash uint64
}

func main() {
	var opts options
	flag.StringVar(&opts.root, "root", "../..", "repository root")
	flag.StringVar(&opts.states, "states", "", "pinned block_states.nbt (default: shared catalog)")
	flag.StringVar(&opts.output, "out", "", "output TSV (default: active assets metadata)")
	flag.BoolVar(&opts.check, "check", false, "compare the generated table without writing")
	flag.Parse()
	if err := run(opts); err != nil {
		fmt.Fprintln(os.Stderr, "serverdefined:", err)
		os.Exit(1)
	}
}

func run(opts options) error {
	var target targetManifest
	if err := readJSON(filepath.Join(opts.root, "assets/bedrock-target.json"), &target); err != nil {
		return err
	}
	var projection projectionManifest
	projectionPath := filepath.Join(opts.root, fmt.Sprintf("assets/block-projection-v%d.json", target.Protocol))
	if err := readJSON(projectionPath, &projection); err != nil {
		return err
	}
	versionMatches := projection.Protocol == target.Protocol && projection.GameVersion == target.GameVersion
	registryMatches := projection.Output.Path == target.Artifacts.BlockRegistry &&
		projection.Output.SHA256 == target.Hashes.BlockRegistry
	if !versionMatches || !registryMatches {
		return errors.New("projection binding does not match the active target")
	}
	if _, err := readPinned(filepath.Join(opts.root, projection.Output.Path), projection.Output.SHA256); err != nil {
		return err
	}
	data, err := projectionStates(projection, target, opts.states)
	if err != nil {
		return err
	}
	entries, err := decodeStates(data, projection.Projection.States)
	if err != nil {
		return err
	}
	table, err := buildTable(entries, definitionOnlyNames(entries), projection.Output.SHA256)
	if err != nil {
		return err
	}
	if opts.output == "" {
		opts.output = filepath.Join(opts.root,
			fmt.Sprintf("crates/assets/data/server-defined-blocks-v%d.tsv", target.Protocol))
	}
	if opts.check {
		current, err := os.ReadFile(opts.output)
		if err != nil {
			return err
		}
		if !bytes.Equal(current, table) {
			return fmt.Errorf("%s differs from the pinned generated table", opts.output)
		}
		return nil
	}
	return os.WriteFile(opts.output, table, 0o644)
}

// projectionStates binds the default palette and any file override to the active shared catalog.
func projectionStates(projection projectionManifest, target targetManifest, override string) ([]byte, error) {
	if projection.Source.Module != shared.ModulePath ||
		projection.Source.SourceLockSHA256 != shared.SourceLockSHA256 ||
		registry.SourceLockSHA256 != shared.SourceLockSHA256 ||
		projection.Projection.States != sharedblock.StateCount() ||
		shared.MinecraftVersion != target.GameVersion || shared.ProtocolVersion != target.Protocol {
		return nil, errors.New("shared block-state source does not match the active projection")
	}
	data := registry.BlockStatesNBT()
	if override != "" {
		return readPinned(override, fmt.Sprintf("%x", sha256.Sum256(data)))
	}
	return data, nil
}

func readJSON(path string, value any) error {
	data, err := os.ReadFile(path)
	if err != nil {
		return err
	}
	if err := json.Unmarshal(data, value); err != nil {
		return fmt.Errorf("decode %s: %w", path, err)
	}
	return nil
}

func readPinned(path, digest string) ([]byte, error) {
	data, err := os.ReadFile(path)
	if err != nil {
		return nil, err
	}
	if actual := fmt.Sprintf("%x", sha256.Sum256(data)); actual != digest {
		return nil, fmt.Errorf("%s SHA-256 mismatch: want %s, got %s", path, digest, actual)
	}
	return data, nil
}

// definitionOnlyNames returns the palette blocks a remote session admits only from the
// server's definitions, as classified by the shared catalog.
func definitionOnlyNames(entries []sourceEntry) map[string]bool {
	names := make(map[string]bool)
	for _, entry := range entries {
		if registry.DefinitionOnly(entry.name) {
			names[entry.name] = true
		}
	}
	return names
}

func decodeStates(data []byte, count int) ([]sourceEntry, error) {
	decoder := nbt.NewDecoder(bytes.NewReader(data))
	entries := make([]sourceEntry, 0, count)
	for index := range count {
		var state struct {
			Name       string         `nbt:"name"`
			Properties map[string]any `nbt:"states"`
			Version    int32          `nbt:"version"`
		}
		if err := decoder.Decode(&state); err != nil {
			return nil, fmt.Errorf("decode pinned block state %d: %w", index, err)
		}
		hash := fnv.New64()
		_, _ = hash.Write([]byte(state.Name))
		entries = append(entries, sourceEntry{name: state.Name, hash: hash.Sum64()})
	}
	return entries, nil
}

func buildTable(entries []sourceEntry, names map[string]bool, registryHash string) ([]byte, error) {
	entries = slices.Clone(entries)
	slices.SortStableFunc(entries, compareEntries)
	var out bytes.Buffer
	out.WriteString("# cinnabar.server-defined-blocks.v1\n")
	fmt.Fprintf(&out, "# registry_sha256=%s\n", registryHash)
	out.WriteString("# block_name\tfirst_internal_id\tstate_count\n")
	seen := make(map[string]bool, len(names))
	for start := 0; start < len(entries); {
		name := entries[start].name
		end := start + 1
		for end < len(entries) && entries[end].name == name {
			end++
		}
		if names[name] {
			if seen[name] {
				return nil, fmt.Errorf("block %q has noncontiguous canonical states", name)
			}
			seen[name] = true
			fmt.Fprintf(&out, "%s\t%d\t%d\n", name, start, end-start)
		}
		start = end
	}
	for name := range names {
		if !seen[name] {
			return nil, fmt.Errorf("vanilla definition %q is missing from the projection source", name)
		}
	}
	return out.Bytes(), nil
}

func compareEntries(a, b sourceEntry) int {
	if a.hash < b.hash {
		return -1
	}
	if a.hash > b.hash {
		return 1
	}
	return strings.Compare(a.name, b.name)
}

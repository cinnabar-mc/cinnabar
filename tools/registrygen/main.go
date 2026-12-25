package main

import (
	"encoding/json"
	"flag"
	"fmt"
	"os"
	"path/filepath"

	_ "github.com/df-mc/dragonfly/server/item"
	_ "github.com/df-mc/dragonfly/server/world/biome"
)

const (
	dragonflyModule    = "github.com/df-mc/dragonfly"
	dragonflyVersion   = "v0.11.5"
	dragonflyModuleSum = "h1:amqepXVBRBi/e5j1K2H8GjNFgpMs6FP1RQgNH0Myfn0="
)

type BlockItemRoute struct {
	Identifier  string          `json:"identifier"`
	Metadata    uint32          `json:"metadata"`
	BlockName   string          `json:"block_name"`
	BlockState  json.RawMessage `json:"block_state"`
	BlockVisual uint32          `json:"block_visual"`
}

type BlockItemRouteTable struct {
	Schema               uint32           `json:"schema"`
	Protocol             uint32           `json:"protocol"`
	CanonicalBlockStates uint32           `json:"canonical_block_states"`
	DragonflyModule      string           `json:"dragonfly_module"`
	DragonflyVersion     string           `json:"dragonfly_version"`
	DragonflyModuleSum   string           `json:"dragonfly_module_sum"`
	BREGSHA256           string           `json:"breg_sha256"`
	Routes               []BlockItemRoute `json:"routes"`
}

type bregLightIdentity struct {
	SequentialID uint32
	NetworkHash  uint32
	Name         string
	StateJSON    []byte
}

type ScalarKind uint8

const (
	ScalarByte ScalarKind = iota + 1
	ScalarInt
	ScalarString
)

type TypedScalar struct {
	Kind   ScalarKind
	Byte   byte
	Int    int32
	String string
}

type StateProperty struct {
	Name  string
	Value TypedScalar
}

type SourceState struct {
	Name          string
	Properties    []StateProperty
	Ordinal       uint32
	NetworkHash   uint32
	Flags         uint8
	CollisionSeed CollisionSeed
}

const (
	modelFlagPowered uint32 = 1 << iota
	modelFlagPressed
	modelFlagAttached
	modelFlagHanging
	modelFlagHead
	modelFlagOccupied
	modelFlagInWall
	modelFlagUpper
)

func (s *ModelState) Set(field ModelStateField, value uint32) {
	if field == 0 || field > maxModelStateField {
		panic("invalid model state field")
	}
	bit := uint8(1 << (field - 1))
	s.Mask |= bit
	s.Values[field-1] = value
}

func (s ModelState) Get(field ModelStateField) (uint32, bool) {
	if field == 0 || field > maxModelStateField {
		return 0, false
	}
	bit := uint8(1 << (field - 1))
	return s.Values[field-1], s.Mask&bit != 0
}

func main() {
	factsOut := flag.String("facts-out", "", "export raw shared catalog facts for the Rust compiler")
	out := flag.String("out", "", "path to write the v2259 block registry")
	lightOut := flag.String("light-out", "", "path to write the v2259 block light registry")
	physicsV2259Out := flag.String("physics-v2259-out", "", "path to write the projected protocol-2259 block physics registry")
	physicsV2259SHAOut := flag.String("physics-v2259-sha-out", "", "optional path to write the v2259 physics registry SHA-256")
	physicsV2259BREG := flag.String("physics-v2259-breg", "", "checked-in protocol-2259 BREG1003 whose exact bytes the physics projection binds")
	physicsV2259Manifest := flag.String("physics-v2259-manifest", "", "reviewed v2259 block-projection manifest cross-checked against the projection")
	biomeOut := flag.String("biome-out", "", "path to write the v2259 biome registry")
	biomeV2259Allowlist := flag.String("biome-v2259-allowlist", "", "reviewed retail biome allowlist")
	biomeV2259Manifest := flag.String("biome-v2259-manifest", "", "path to write the v2259 projection manifest")
	blockV2259LegacyBREG := flag.String("block-v2259-legacy-breg", "", "reviewed protocol-1001 BREG used for conservative projection")
	blockV2259Allowlist := flag.String("block-v2259-allowlist", "", "reviewed retail item allowlist")
	blockV2259Manifest := flag.String("block-v2259-manifest", "", "path to write the v2259 block projection manifest")
	blockItemOut := flag.String("block-item-out", "", "optional reviewed block-item route JSON output")
	blockItemBREG := flag.String("block-item-breg", "", "existing reviewed BREG1003 used for block-item routes")
	fallbackIn := flag.String("fallback-in", "", "existing CVFB1001 inventory to filter")
	fallbackOut := flag.String("fallback-out", "", "path to write the filtered CVFB1001 inventory")
	fallbackBREG := flag.String("fallback-breg", "", "projected BREG1003 used to select fallback exclusions")
	fallbackRekeyIn := flag.String("fallback-rekey-in", "", "existing protocol-1001-keyed CVFB1001 inventory to rekey")
	rekeyLegacyBREG := flag.String("legacy-breg", "", "checked-in protocol-1001 BREG1003 naming the rekey input identities")
	rekeyNewBREG := flag.String("new-breg", "", "checked-in protocol-2259 BREG1003 supplying the rekeyed network hashes")
	fallbackRekeyOut := flag.String("fallback-rekey-out", "", "path to write the rekeyed CVFB1001 inventory")
	fallbackRekeyManifest := flag.String("fallback-rekey-manifest", "", "optional path to write the rekeyed source manifest")
	flag.Parse()
	if *factsOut != "" {
		if err := exportCompilerFacts(*factsOut); err != nil {
			fmt.Fprintln(os.Stderr, err)
			os.Exit(1)
		}
		return
	}
	if *fallbackRekeyIn != "" || *rekeyLegacyBREG != "" || *rekeyNewBREG != "" || *fallbackRekeyOut != "" || *fallbackRekeyManifest != "" {
		if *fallbackRekeyIn == "" || *rekeyLegacyBREG == "" || *rekeyNewBREG == "" || *fallbackRekeyOut == "" ||
			*out != "" || *lightOut != "" ||
			*physicsV2259Out != "" || *physicsV2259SHAOut != "" || *physicsV2259BREG != "" || *physicsV2259Manifest != "" ||
			*biomeOut != "" ||
			*biomeV2259Allowlist != "" || *biomeV2259Manifest != "" ||
			*blockItemOut != "" || *blockItemBREG != "" ||
			*blockV2259LegacyBREG != "" ||
			*blockV2259Allowlist != "" || *blockV2259Manifest != "" ||
			*fallbackIn != "" || *fallbackOut != "" || *fallbackBREG != "" {
			fmt.Fprintln(os.Stderr, "registrygen: fallback rekey mode requires only -fallback-rekey-in, -legacy-breg, -new-breg, and -fallback-rekey-out")
			fmt.Fprintf(os.Stderr, "example: go run ./tools/registrygen -fallback-rekey-in crates/pack-compiler/data/vanilla-fallback-v1001.bin -legacy-breg crates/assets/data/block-registry-v1001.bin -new-breg crates/assets/data/block-registry-v2259.bin -fallback-rekey-out crates/assets/data/vanilla-fallback-v2259.bin [-fallback-rekey-manifest assets/vanilla-fallback-source-v2259.json]\n")
			os.Exit(2)
		}
		stats, err := writeRekeyedFallback(*fallbackRekeyIn, *rekeyLegacyBREG, *rekeyNewBREG, *fallbackRekeyOut, *fallbackRekeyManifest)
		if err != nil {
			fmt.Fprintf(os.Stderr, "registrygen: %v\n", err)
			os.Exit(1)
		}
		if *fallbackRekeyManifest == "" {
			rekeyReportBytes, marshalErr := json.MarshalIndent(fallbackRekeyReport{
				InputEntries:     stats.InputEntries,
				ReservedExcluded: stats.ReservedExcluded,
				OutputEntries:    stats.OutputEntries,
				Output:           filepath.ToSlash(*fallbackRekeyOut),
			}, "", "  ")
			if marshalErr != nil {
				fmt.Fprintf(os.Stderr, "registrygen: encode rekey report: %v\n", marshalErr)
				os.Exit(1)
			}
			fmt.Println(string(rekeyReportBytes))
		}
		return
	}
	if *physicsV2259Out != "" || *physicsV2259BREG != "" || *physicsV2259SHAOut != "" || *physicsV2259Manifest != "" {
		if *physicsV2259Out == "" || *physicsV2259BREG == "" ||
			*out != "" || *lightOut != "" || *biomeOut != "" ||
			*biomeV2259Allowlist != "" || *biomeV2259Manifest != "" ||
			*blockItemOut != "" || *blockItemBREG != "" ||
			*fallbackIn != "" || *fallbackOut != "" || *fallbackBREG != "" ||
			*blockV2259LegacyBREG != "" ||
			*blockV2259Allowlist != "" || *blockV2259Manifest != "" {
			fmt.Fprintln(os.Stderr, "registrygen: v2259 physics mode requires only -physics-v2259-out and -physics-v2259-breg")
			fmt.Fprintf(os.Stderr, "example: go run ./tools/registrygen -physics-v2259-out %s -physics-v2259-breg %s [-physics-v2259-sha-out <path>] [-physics-v2259-manifest assets/block-projection-v2259.json]\n", v2259PhysicsOutputPath, v2259PhysicsBREGInputPath)
			os.Exit(2)
		}
		if err := writeV2259PhysicsProjection(*physicsV2259BREG, *physicsV2259Out, *physicsV2259SHAOut, *physicsV2259Manifest); err != nil {
			fmt.Fprintf(os.Stderr, "registrygen: %v\n", err)
			os.Exit(1)
		}
		return
	}
	if *blockV2259LegacyBREG != "" || *blockV2259Allowlist != "" || *blockV2259Manifest != "" {
		if *out == "" || *blockV2259LegacyBREG == "" ||
			*blockV2259Allowlist == "" || *blockV2259Manifest == "" || *biomeOut != "" ||
			*biomeV2259Allowlist != "" || *biomeV2259Manifest != "" ||
			*blockItemOut != "" || *blockItemBREG != "" ||
			*fallbackIn != "" || *fallbackOut != "" || *fallbackBREG != "" {
			fmt.Fprintln(os.Stderr, "registrygen: v2259 block mode requires its legacy render registry, retail allowlist, output, and manifest flags")
			os.Exit(2)
		}
		if err := writeV2259BlockProjection(*blockV2259LegacyBREG, *blockV2259Allowlist, *out, *lightOut, *blockV2259Manifest); err != nil {
			fmt.Fprintf(os.Stderr, "registrygen: %v\n", err)
			os.Exit(1)
		}
		return
	}
	if *biomeV2259Allowlist != "" || *biomeV2259Manifest != "" {
		if *biomeOut == "" || *biomeV2259Allowlist == "" || *biomeV2259Manifest == "" ||
			*out != "" || *lightOut != "" ||
			*blockItemOut != "" || *blockItemBREG != "" || *fallbackIn != "" ||
			*fallbackOut != "" || *fallbackBREG != "" {
			fmt.Fprintln(os.Stderr, "registrygen: v2259 biome mode requires only its allowlist, output, and manifest flags")
			os.Exit(2)
		}
		if err := writeV2259BiomeProjection(*biomeV2259Allowlist, *biomeOut, *biomeV2259Manifest); err != nil {
			fmt.Fprintf(os.Stderr, "registrygen: %v\n", err)
			os.Exit(1)
		}
		return
	}
	if *fallbackIn != "" || *fallbackOut != "" || *fallbackBREG != "" {
		if *fallbackIn == "" || *fallbackOut == "" || *fallbackBREG == "" || *out != "" || *lightOut != "" || *biomeOut != "" || *blockItemOut != "" {
			fmt.Fprintln(os.Stderr, "registrygen: -fallback-in, -fallback-out, and -fallback-breg must be supplied together in standalone mode")
			os.Exit(2)
		}
		if err := writeFilteredFallback(*fallbackIn, *fallbackOut, *fallbackBREG); err != nil {
			fmt.Fprintf(os.Stderr, "registrygen: %v\n", err)
			os.Exit(1)
		}
		return
	}
	if *blockItemOut != "" || *blockItemBREG != "" {
		if *blockItemOut == "" || *blockItemBREG == "" || *out != "" || *lightOut != "" || *biomeOut != "" {
			fmt.Fprintln(os.Stderr, "registrygen: -block-item-out and -block-item-breg must be supplied together in standalone mode")
			os.Exit(2)
		}
		if err := writeBlockItemRouteTable(*blockItemOut, *blockItemBREG); err != nil {
			fmt.Fprintf(os.Stderr, "registrygen: %v\n", err)
			os.Exit(1)
		}
		return
	}
	fmt.Fprintln(os.Stderr, "registrygen: no complete generation mode was selected")
	os.Exit(2)
}

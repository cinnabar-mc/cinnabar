package main

import (
	"bytes"
	"crypto/sha256"
	"encoding/binary"
	"encoding/hex"
	"fmt"
	"math"
	"math/rand"
	"os"
	"slices"
	"strings"
	"testing"

	"github.com/df-mc/dragonfly/server/block"
	"github.com/df-mc/dragonfly/server/block/model"
	"github.com/df-mc/dragonfly/server/world"
)

type fixtureBlockItem struct {
	itemName  string
	metadata  int16
	blockName string
	state     map[string]any
}

func (f fixtureBlockItem) EncodeItem() (string, int16)           { return f.itemName, f.metadata }
func (f fixtureBlockItem) EncodeBlock() (string, map[string]any) { return f.blockName, f.state }
func (fixtureBlockItem) Hash() (uint64, uint64)                  { return 1, 1 }
func (fixtureBlockItem) Model() world.BlockModel                 { return nil }

func TestGenerateBlockItemRoutesPreservesExactMetadataAndState(t *testing.T) {
	state, err := canonicalTypedState([]StateProperty{{Name: "variant", Value: TypedScalar{Kind: ScalarInt, Int: 3}}})
	if err != nil {
		t.Fatal(err)
	}
	records := []bregLightIdentity{{SequentialID: 0, Name: "minecraft:air", StateJSON: []byte("{}")}, {SequentialID: 1, Name: "minecraft:test_block", StateJSON: state}}
	breg := []byte("reviewed BREG bytes")
	table, err := generateBlockItemRouteTable([]world.Item{fixtureBlockItem{itemName: "minecraft:test_item", metadata: -1, blockName: "minecraft:test_block", state: map[string]any{"variant": int32(3)}}}, records, breg, nil, 1001, false)
	if err != nil {
		t.Fatalf("generate routes: %v", err)
	}
	if len(table.Routes) != 1 || table.Routes[0].Identifier != "minecraft:test_item" || table.Routes[0].Metadata != math.MaxUint32 || table.Routes[0].BlockVisual != 1 || !bytes.Equal(table.Routes[0].BlockState, state) {
		t.Fatalf("unexpected exact route: %#v", table.Routes)
	}
	if table.BREGSHA256 != fmt.Sprintf("%x", sha256.Sum256(breg)) || table.DragonflyModuleSum == "" {
		t.Fatalf("missing provenance: %#v", table)
	}
}

func TestGenerateBlockItemRoutesRejectsDuplicateMissingAndAmbiguousStates(t *testing.T) {
	item := fixtureBlockItem{itemName: "minecraft:test_item", blockName: "minecraft:test_block"}
	record := bregLightIdentity{SequentialID: 0, Name: "minecraft:test_block", StateJSON: []byte("{}")}
	if _, err := generateBlockItemRouteTable([]world.Item{item, item}, []bregLightIdentity{record}, []byte("breg"), nil, 1001, false); err == nil {
		t.Fatal("duplicate route accepted")
	}
	if _, err := generateBlockItemRouteTable([]world.Item{item}, nil, []byte("breg"), nil, 1001, false); err == nil {
		t.Fatal("missing state accepted")
	}
	if _, err := generateBlockItemRouteTable([]world.Item{item}, []bregLightIdentity{record, record}, []byte("breg"), nil, 1001, false); err == nil {
		t.Fatal("ambiguous state accepted")
	}
}

func TestCheckedInV2259BlockItemRoutesMatchPinnedGenerator(t *testing.T) {
	assertCheckedInBlockItemRoutesMatchPinnedGenerator(t, v2259BlockProtocol)
}

// assertCheckedInBlockItemRoutesMatchPinnedGenerator verifies that a checked-in
// route table is the byte-for-byte output of the pinned Dragonfly generator.
func assertCheckedInBlockItemRoutesMatchPinnedGenerator(t *testing.T, protocol uint32) {
	t.Helper()
	breg, err := os.ReadFile(fmt.Sprintf("../../crates/assets/data/block-registry-v%d.bin", protocol))
	if err != nil {
		t.Fatal(err)
	}
	records, err := readBREG1003IdentitiesForProtocol(breg, protocol)
	if err != nil {
		t.Fatal(err)
	}
	table, err := generateBlockItemRouteTable(world.Items(), records, breg, world.DefaultBlockRegistry, protocol, protocol == v2259BlockProtocol)
	if err != nil {
		t.Fatal(err)
	}
	encoded, err := encodeBlockItemRouteTable(table, protocol)
	if err != nil {
		t.Fatal(err)
	}
	want, err := os.ReadFile(fmt.Sprintf("../../crates/assets/data/block-item-routes-v%d.json", protocol))
	if err != nil {
		t.Fatal(err)
	}
	// Git may materialize text fixtures with CRLF on Windows. The generator's
	// canonical JSON remains LF-delimited, so normalize only the checkout form.
	want = bytes.ReplaceAll(want, []byte("\r\n"), []byte("\n"))
	if !bytes.Equal(encoded, want) {
		t.Fatal("checked-in block item routes are stale")
	}
}

type classifierBlock struct {
	name       string
	properties map[string]any
	stateHash  uint64
	model      world.BlockModel
}

func (b classifierBlock) EncodeBlock() (string, map[string]any) {
	return b.name, b.properties
}

func (b classifierBlock) Hash() (uint64, uint64) {
	return 1, b.stateHash
}

func (b classifierBlock) Model() world.BlockModel {
	return b.model
}

func TestEncodeSortsRecordsAndMatchesExactBytes(t *testing.T) {
	records := []Record{
		{
			SequentialID: 2,
			NetworkHash:  0xaabbccdd,
			Flags:        flagCubeGeometry | flagOccludesFullFace,
			Name:         "zeta",
			StateJSON:    []byte(`{}`),
		},
		{
			SequentialID: 1,
			NetworkHash:  0x11223344,
			Flags:        flagAir,
			Name:         "alpha",
			StateJSON:    []byte(`{"a":1}`),
		},
	}

	got, err := encode(records)
	if err != nil {
		t.Fatalf("encode: %v", err)
	}
	want, err := hex.DecodeString("4252454731303033e90300000200000002000000000000000000000002000000020000000100000044332211010000000000020000000500070000000000000000000000000000000000000000000000000000000000000000000000616c7068617b2261223a317d02000000ddccbbaa0600000000000200000004000200000000000000000000000000000000000000000000000000000000000000000000007a6574617b7d")
	if err != nil {
		t.Fatalf("decode expected BREG1003 fixture: %v", err)
	}
	if !bytes.Equal(got, want) {
		t.Fatalf("encoded bytes:\n got: %x\nwant: %x", got, want)
	}
	if records[0].SequentialID != 2 || records[1].SequentialID != 1 {
		t.Fatal("encode mutated the input order")
	}
}

func TestEncodeRejectsDuplicateSequentialIDs(t *testing.T) {
	records := []Record{
		testRecord(7, 100),
		testRecord(7, 101),
	}
	_, err := encode(records)
	if err == nil || !strings.Contains(err.Error(), "duplicate sequential ID") {
		t.Fatalf("encode error = %v, want duplicate sequential ID", err)
	}
}

func TestEncodeRejectsDuplicateNetworkHashes(t *testing.T) {
	records := []Record{
		testRecord(7, 100),
		testRecord(8, 100),
	}
	_, err := encode(records)
	if err == nil || !strings.Contains(err.Error(), "duplicate network hash") {
		t.Fatalf("encode error = %v, want duplicate network hash", err)
	}
}

func TestEncodeRejectsInvalidFlagSemantics(t *testing.T) {
	tests := []struct {
		name     string
		flags    uint8
		wantFlag string
	}{
		{name: "unknown bit", flags: 1 << 4, wantFlag: "0x10"},
		{name: "air and cube", flags: flagAir | flagCubeGeometry, wantFlag: "0x3"},
		{name: "occluder without cube", flags: flagOccludesFullFace, wantFlag: "0x4"},
		{name: "leaf without cube", flags: flagLeafModel, wantFlag: "0x8"},
		{
			name:     "leaf and occluder",
			flags:    flagCubeGeometry | flagOccludesFullFace | flagLeafModel,
			wantFlag: "0xe",
		},
	}
	for _, test := range tests {
		t.Run(test.name, func(t *testing.T) {
			record := testRecord(77, 100)
			record.Flags = test.flags
			_, err := encode([]Record{record})
			if err == nil || !strings.Contains(err.Error(), "sequential ID 77") || !strings.Contains(err.Error(), test.wantFlag) {
				t.Fatalf("encode error = %v, want sequential ID 77 and flag %s", err, test.wantFlag)
			}
		})
	}
}

func TestApprovedUnknownFullCubeStateAcceptsOnlyExactPinnedSchemas(t *testing.T) {
	accepted := []struct {
		name       string
		properties map[string]any
	}{
		{name: "minecraft:mycelium", properties: nil},
		{name: "minecraft:mycelium", properties: map[string]any{}},
		{name: "minecraft:red_mushroom_block", properties: map[string]any{"huge_mushroom_bits": int32(0)}},
		{name: "minecraft:red_mushroom_block", properties: map[string]any{"huge_mushroom_bits": int32(15)}},
		{name: "minecraft:brown_mushroom_block", properties: map[string]any{"huge_mushroom_bits": int32(7)}},
		{name: "minecraft:mushroom_stem", properties: map[string]any{"huge_mushroom_bits": int32(12)}},
	}
	for _, test := range accepted {
		if !approvedUnknownFullCubeState(test.name, test.properties) {
			t.Errorf("approvedUnknownFullCubeState(%q, %#v) = false, want true", test.name, test.properties)
		}
	}

	rejected := []struct {
		name       string
		properties map[string]any
	}{
		{name: "minecraft:stone", properties: map[string]any{}},
		{name: "minecraft:red_mushroom", properties: map[string]any{"huge_mushroom_bits": int32(0)}},
		{name: "minecraft:mycelium", properties: map[string]any{"unexpected": int32(0)}},
		{name: "minecraft:red_mushroom_block", properties: nil},
		{name: "minecraft:red_mushroom_block", properties: map[string]any{}},
		{name: "minecraft:red_mushroom_block", properties: map[string]any{"huge_mushroom_bits": int32(0), "unexpected": int32(0)}},
		{name: "minecraft:red_mushroom_block", properties: map[string]any{"huge_mushroom_bits": int32(-1)}},
		{name: "minecraft:red_mushroom_block", properties: map[string]any{"huge_mushroom_bits": int32(16)}},
		{name: "minecraft:red_mushroom_block", properties: map[string]any{"huge_mushroom_bits": uint8(0)}},
		{name: "minecraft:red_mushroom_block", properties: map[string]any{"huge_mushroom_bits": int(0)}},
		{name: "minecraft:red_mushroom_block", properties: map[string]any{"huge_mushroom_bits": float64(0)}},
		{name: "minecraft:red_mushroom_block", properties: map[string]any{"huge_mushroom_bits": "0"}},
		{name: "minecraft:red_mushroom_block", properties: map[string]any{"huge_mushroom_bits": false}},
	}
	for _, test := range rejected {
		if approvedUnknownFullCubeState(test.name, test.properties) {
			t.Errorf("approvedUnknownFullCubeState(%q, %#v) = true, want false", test.name, test.properties)
		}
	}
}

func TestClassifyFlagsSeparatesSolidLeavesAndOtherModels(t *testing.T) {
	if got := classifyFlags(block.Stone{}); got != flagCubeGeometry|flagOccludesFullFace {
		t.Fatalf("stone flags = %#x", got)
	}
	leaf := block.Leaves{Type: block.CherryLeaves(), Persistent: true}
	if got := classifyFlags(leaf); got != flagCubeGeometry|flagLeafModel {
		t.Fatalf("cherry leaf flags = %#x", got)
	}
	if got := classifyFlags(block.Torch{}); got != 0 {
		t.Fatalf("torch flags = %#x", got)
	}
}

func TestClassifyFlagsPreservesSolidAndFailsClosedOverrides(t *testing.T) {
	tests := []struct {
		name  string
		block classifierBlock
		want  uint8
	}{
		{
			name:  "implemented solid",
			block: classifierBlock{name: "minecraft:stone", stateHash: 1, model: model.Solid{}},
			want:  flagCubeGeometry | flagOccludesFullFace,
		},
		{
			name:  "approved unknown",
			block: classifierBlock{name: "minecraft:mycelium", stateHash: math.MaxUint64, model: model.Empty{}},
			want:  flagCubeGeometry | flagOccludesFullFace,
		},
		{
			name:  "implemented non-solid target",
			block: classifierBlock{name: "minecraft:mycelium", stateHash: 1, model: model.Empty{}},
			want:  0,
		},
		{
			name:  "unapproved unknown",
			block: classifierBlock{name: "minecraft:acacia_sapling", stateHash: math.MaxUint64, model: model.Empty{}},
			want:  0,
		},
	}
	for _, test := range tests {
		t.Run(test.name, func(t *testing.T) {
			if got := classifyFlags(test.block); got != test.want {
				t.Fatalf("classifyFlags() = %#x, want %#x", got, test.want)
			}
		})
	}
}

func TestEncodeIsStableAcrossShuffledInputs(t *testing.T) {
	validFlags := []uint8{
		0,
		flagAir,
		flagCubeGeometry,
		flagCubeGeometry | flagOccludesFullFace,
		flagCubeGeometry | flagLeafModel,
	}
	records := make([]Record, 16)
	for i := range records {
		records[i] = Record{
			SequentialID: uint32(i),
			NetworkHash:  uint32(10_000 + i),
			Flags:        validFlags[i%len(validFlags)],
			Name:         "minecraft:block_" + string(rune('a'+i)),
			StateJSON:    []byte(`{"value":1}`),
		}
	}
	want, err := encode(records)
	if err != nil {
		t.Fatalf("encode baseline: %v", err)
	}

	rng := rand.New(rand.NewSource(42))
	for iteration := 0; iteration < 100; iteration++ {
		shuffled := append([]Record(nil), records...)
		rng.Shuffle(len(shuffled), func(i, j int) {
			shuffled[i], shuffled[j] = shuffled[j], shuffled[i]
		})
		got, err := encode(shuffled)
		if err != nil {
			t.Fatalf("encode shuffle %d: %v", iteration, err)
		}
		if !bytes.Equal(got, want) {
			t.Fatalf("shuffle %d produced different bytes", iteration)
		}
	}
}

func TestEncodeRejectsOversizedInputs(t *testing.T) {
	tests := []struct {
		name    string
		records []Record
		wantErr string
	}{
		{
			name:    "record count",
			records: make([]Record, maxRecordCount+1),
			wantErr: "too many records",
		},
		{
			name: "name",
			records: []Record{{
				SequentialID: 1,
				NetworkHash:  2,
				Name:         strings.Repeat("a", maxNameBytes+1),
				StateJSON:    []byte(`{}`),
			}},
			wantErr: "name too long",
		},
		{
			name: "state",
			records: []Record{{
				SequentialID: 1,
				NetworkHash:  2,
				Name:         "minecraft:test",
				StateJSON:    bytes.Repeat([]byte{'x'}, maxStateBytes+1),
			}},
			wantErr: "state payload too large",
		},
	}

	for _, tt := range tests {
		t.Run(tt.name, func(t *testing.T) {
			_, err := encode(tt.records)
			if err == nil || !strings.Contains(err.Error(), tt.wantErr) {
				t.Fatalf("encode error = %v, want %q", err, tt.wantErr)
			}
		})
	}
}

func TestCollectDefaultBlockRegistry(t *testing.T) {
	records, err := collect(world.DefaultBlockRegistry)
	if err != nil {
		t.Fatalf("collect registry: %v", err)
	}
	if len(records) != v2259BlockStateCount {
		t.Fatalf("registry record count = %d, want %d", len(records), v2259BlockStateCount)
	}
	air := findByName(t, records, "minecraft:air")
	if air.Flags != flagAir {
		t.Fatalf("air flags = %#x, want %#x", air.Flags, flagAir)
	}
	if air.NetworkHash != 0xdbf44120 {
		t.Fatalf("air hash = %#x", air.NetworkHash)
	}
	stone := findByName(t, records, "minecraft:stone")
	if stone.Flags != flagCubeGeometry|flagOccludesFullFace {
		t.Fatalf("stone flags = %#x, want cube+occluder", stone.Flags)
	}

	var cubeCount, occluderCount, leafCount, airCount int
	leafNames := map[string]struct{}{}
	for _, record := range records {
		if !validRecordFlags(record.Flags) {
			t.Fatalf("record %d has invalid flags %#x", record.SequentialID, record.Flags)
		}
		if record.Flags&flagCubeGeometry != 0 {
			cubeCount++
		}
		if record.Flags&flagOccludesFullFace != 0 {
			occluderCount++
		}
		if record.Flags&flagLeafModel != 0 {
			leafCount++
			leafNames[record.Name] = struct{}{}
			want := flagCubeGeometry | flagLeafModel
			if record.Flags != want {
				t.Errorf("leaf %s state %s flags = %#x, want %#x", record.Name, record.StateJSON, record.Flags, want)
			}
		}
		if record.Flags&flagAir != 0 {
			airCount++
		}
	}
	if cubeCount != 746 || occluderCount != 690 || leafCount != 56 || airCount != 1 {
		t.Fatalf("flag counts cube=%d occluder=%d leaf=%d air=%d, want 746/690/56/1", cubeCount, occluderCount, leafCount, airCount)
	}
	wantLeafNames := []string{
		"minecraft:acacia_leaves",
		"minecraft:azalea_leaves",
		"minecraft:azalea_leaves_flowered",
		"minecraft:birch_leaves",
		"minecraft:cherry_leaves",
		"minecraft:dark_oak_leaves",
		"minecraft:jungle_leaves",
		"minecraft:mangrove_leaves",
		"minecraft:oak_leaves",
		"minecraft:orange_poplar_leaves",
		"minecraft:pale_oak_leaves",
		"minecraft:red_poplar_leaves",
		"minecraft:spruce_leaves",
		"minecraft:yellow_poplar_leaves",
	}
	if len(leafNames) != len(wantLeafNames) {
		t.Fatalf("distinct leaf names = %d, want %d: %#v", len(leafNames), len(wantLeafNames), leafNames)
	}
	for _, name := range wantLeafNames {
		if _, ok := leafNames[name]; !ok {
			t.Errorf("leaf name %s is absent", name)
		}
	}

	for name, wantCount := range map[string]int{
		"minecraft:mycelium":             1,
		"minecraft:red_mushroom_block":   16,
		"minecraft:brown_mushroom_block": 16,
		"minecraft:mushroom_stem":        16,
	} {
		matches := findAllByName(records, name)
		if len(matches) != wantCount {
			t.Errorf("%s state count = %d, want %d", name, len(matches), wantCount)
			continue
		}
		for _, record := range matches {
			if record.Flags != flagCubeGeometry|flagOccludesFullFace {
				t.Errorf("%s state %s flags = %#x, want cube+occluder", name, record.StateJSON, record.Flags)
			}
		}
	}

	for _, name := range []string{
		"minecraft:acacia_sapling",
		"minecraft:cactus_flower",
		"minecraft:flower_pot",
		"minecraft:iron_door",
		"minecraft:iron_trapdoor",
	} {
		matches := findAllByName(records, name)
		if len(matches) == 0 {
			t.Errorf("negative-control block %s is absent", name)
			continue
		}
		for _, record := range matches {
			if record.Flags&flagCubeGeometry != 0 {
				t.Errorf("negative-control block %s state %s was marked cube geometry", name, record.StateJSON)
			}
		}
	}
}

func testRecord(sequentialID, networkHash uint32) Record {
	return Record{
		SequentialID: sequentialID,
		NetworkHash:  networkHash,
		Name:         "minecraft:test",
		StateJSON:    []byte(`{}`),
	}
}

func findByName(t *testing.T, records []Record, name string) Record {
	t.Helper()
	for _, record := range records {
		if record.Name == name {
			return record
		}
	}
	t.Fatalf("record %q not found", name)
	return Record{}
}

func findAllByName(records []Record, name string) []Record {
	var matches []Record
	for _, record := range records {
		if record.Name == name {
			matches = append(matches, record)
		}
	}
	return matches
}

func byteState(name string, value byte) StateProperty {
	return StateProperty{Name: name, Value: TypedScalar{Kind: ScalarByte, Byte: value}}
}

func intState(name string, value int32) StateProperty {
	return StateProperty{Name: name, Value: TypedScalar{Kind: ScalarInt, Int: value}}
}

func stringState(name, value string) StateProperty {
	return StateProperty{Name: name, Value: TypedScalar{Kind: ScalarString, String: value}}
}

func sourceState(name string, properties ...StateProperty) SourceState {
	return SourceState{Name: name, Properties: properties}
}

func TestLegacyFamilyClassification(t *testing.T) {
	var stairs []Record
	for upsideDown := byte(0); upsideDown < 2; upsideDown++ {
		for facing := int32(0); facing < 4; facing++ {
			r, err := classifyRecord(sourceState(
				"minecraft:oak_stairs",
				intState("weirdo_direction", facing),
				byteState("upside_down_bit", upsideDown),
			))
			if err != nil {
				t.Fatalf("classify stair: %v", err)
			}
			stairs = append(stairs, r)
		}
	}
	for _, record := range stairs {
		if record.ModelFamily != ModelFamilyStair || record.ContributorRole != ContributorPrimary {
			t.Fatalf("stair classification = family %v role %v", record.ModelFamily, record.ContributorRole)
		}
		if record.FaceCoverage != 0 {
			t.Fatalf("stair coverage = %#x, want conservative empty", record.FaceCoverage)
		}
	}

	fixtures := []struct {
		state  SourceState
		family ModelFamily
		role   ContributorRole
		field  ModelStateField
		value  uint32
	}{
		{sourceState("minecraft:short_grass"), ModelFamilyCross, ContributorPrimary, 0, 0},
		{sourceState("minecraft:fern"), ModelFamilyCross, ContributorPrimary, 0, 0},
		{sourceState("minecraft:red_flower", intState("flower_type", 0)), ModelFamilyCross, ContributorPrimary, 0, 0},
		{sourceState("minecraft:wheat", intState("growth", 7)), ModelFamilyCrop, ContributorPrimary, ModelStateGrowth, 7},
		{sourceState("minecraft:melon_stem", intState("growth", 4)), ModelFamilyCrop, ContributorPrimary, ModelStateGrowth, 4},
		{sourceState("minecraft:water", intState("liquid_depth", 15)), ModelFamilyLiquid, ContributorLiquidAdditional, ModelStateLiquidDepth, 15},
		{sourceState("minecraft:flowing_water", intState("liquid_depth", 3)), ModelFamilyLiquid, ContributorLiquidAdditional, ModelStateLiquidDepth, 3},
		{sourceState("minecraft:stone_block_slab", intState("vertical_half", 0)), ModelFamilySlab, ContributorPrimary, ModelStateHalf, 0},
		{sourceState("minecraft:stone_block_slab", intState("vertical_half", 1)), ModelFamilySlab, ContributorPrimary, ModelStateHalf, 1},
		{sourceState("minecraft:double_stone_block_slab"), ModelFamilySlab, ContributorPrimary, ModelStateHalf, 2},
		{sourceState("minecraft:cinnabar_slab", StateProperty{Name: "minecraft:vertical_half", Value: TypedScalar{Kind: ScalarString, String: "top"}}), ModelFamilySlab, ContributorPrimary, ModelStateHalf, 1},
		{sourceState("minecraft:test", StateProperty{Name: "cardinal_direction", Value: TypedScalar{Kind: ScalarString, String: "north"}}), ModelFamilyUnknown, ContributorPrimary, ModelStateOrientation, 2},
		{sourceState("minecraft:vine", intState("vine_direction_bits", 9)), ModelFamilyVine, ContributorPrimary, ModelStateConnections, 9},
		{sourceState("minecraft:iron_bars"), ModelFamilyPane, ContributorPrimary, 0, 0},
		{sourceState("minecraft:red_bed", intState("direction", 2)), ModelFamilyBed, ContributorPrimary, ModelStateOrientation, 2},
		{sourceState("minecraft:dandelion"), ModelFamilyCross, ContributorPrimary, 0, 0},
		{sourceState("minecraft:tall_seagrass"), ModelFamilyAquatic, ContributorPrimary, 0, 0},
		{sourceState("minecraft:cocoa", intState("age", 2)), ModelFamilyCocoa, ContributorPrimary, ModelStateGrowth, 2},
		{sourceState("minecraft:tube_coral_block"), ModelFamilyUnknown, ContributorPrimary, 0, 0},
		{sourceState("minecraft:sea_pickle", intState("cluster_count", 2)), ModelFamilyUnknown, ContributorPrimary, 0, 0},
		{sourceState("minecraft:copper_bars"), ModelFamilyPane, ContributorPrimary, 0, 0},
		{sourceState("minecraft:torchflower"), ModelFamilyCross, ContributorPrimary, 0, 0},
		{sourceState("minecraft:lever", StateProperty{Name: "lever_direction", Value: TypedScalar{Kind: ScalarString, String: "north"}}), ModelFamilyLever, ContributorPrimary, ModelStateOrientation, 4},
		{sourceState("minecraft:barrier"), ModelFamilyInvisible, ContributorPrimary, 0, 0},
		{sourceState("minecraft:dragon_egg"), ModelFamilyDecorative, ContributorPrimary, 0, 0},
		{sourceState("minecraft:brown_mushroom"), ModelFamilyCross, ContributorPrimary, 0, 0},
		{sourceState("minecraft:deadbush"), ModelFamilyCross, ContributorPrimary, 0, 0},
		{sourceState("minecraft:cave_vines", intState("growing_plant_age", 4)), ModelFamilyCross, ContributorPrimary, 0, 0},
		{sourceState("minecraft:white_glazed_terracotta", intState("facing_direction", 2)), ModelFamilyCube, ContributorPrimary, ModelStateOrientation, 2},
		{sourceState("minecraft:chorus_flower", intState("age", 3)), ModelFamilyUnknown, ContributorPrimary, ModelStateGrowth, 3},
		{sourceState("minecraft:waxed_copper_golem_statue", intState("copper_golem_pose", 1)), ModelFamilyStatue, ContributorPrimary, 0, 0},
		{sourceState("minecraft:soul_sand"), ModelFamilyCuboid, ContributorPrimary, 0, 0},
		{sourceState("minecraft:mud"), ModelFamilyCuboid, ContributorPrimary, 0, 0},
		{sourceState("minecraft:cobblestone_wall",
			StateProperty{Name: "wall_connection_type_north", Value: TypedScalar{Kind: ScalarString, String: "short"}},
			StateProperty{Name: "wall_connection_type_east", Value: TypedScalar{Kind: ScalarString, String: "tall"}},
			StateProperty{Name: "wall_connection_type_south", Value: TypedScalar{Kind: ScalarString, String: "none"}},
			StateProperty{Name: "wall_connection_type_west", Value: TypedScalar{Kind: ScalarString, String: "short"}},
			byteState("wall_post_bit", 1)), ModelFamilyWall, ContributorPrimary, ModelStateConnections, 329},
	}
	for _, fixture := range fixtures {
		record, err := classifyRecord(fixture.state)
		if err != nil {
			t.Fatalf("classify %s: %v", fixture.state.Name, err)
		}
		if record.ModelFamily != fixture.family || record.ContributorRole != fixture.role {
			t.Errorf("%s = family %v role %v", fixture.state.Name, record.ModelFamily, record.ContributorRole)
		}
		if fixture.field != 0 {
			value, ok := record.ModelState.Get(fixture.field)
			if !ok || value != fixture.value {
				t.Errorf("%s field %v = %d/%v, want %d", fixture.state.Name, fixture.field, value, ok, fixture.value)
			}
		}
	}
}

func TestVineClassificationCoversEveryProtocol1001DirectionMask(t *testing.T) {
	for mask := uint32(0); mask < 16; mask++ {
		record, err := classifyRecord(sourceState("minecraft:vine", intState("vine_direction_bits", int32(mask))))
		if err != nil {
			t.Fatalf("mask %d: classify: %v", mask, err)
		}
		if record.ModelFamily != ModelFamilyVine {
			t.Errorf("mask %d: family=%v, want Vine", mask, record.ModelFamily)
		}
		connections, ok := record.ModelState.Get(ModelStateConnections)
		if !ok || connections != mask {
			t.Errorf("mask %d: connections=(%d, %t)", mask, connections, ok)
		}
		if record.Flags&(flagCubeGeometry|flagOccludesFullFace) != 0 || record.FaceCoverage != 0 {
			t.Errorf("mask %d: vine acquired full-block geometry/occlusion: flags=%#x coverage=%#x", mask, record.Flags, record.FaceCoverage)
		}
	}
}

func TestChiseledBookshelfClassificationRequiresExactTypedSelectors(t *testing.T) {
	const wantMask = uint8(1<<(ModelStateOrientation-1) | 1<<(ModelStateConnections-1))
	for books := int32(0); books < 64; books++ {
		for direction := int32(0); direction < 4; direction++ {
			record, err := classifyRecord(sourceState(
				"minecraft:chiseled_bookshelf",
				intState("books_stored", books),
				intState("direction", direction),
			))
			if err != nil {
				t.Fatalf("classify books=%d direction=%d: %v", books, direction, err)
			}
			if record.ModelFamily != ModelFamilyChiseledBookshelf {
				t.Fatalf("books=%d direction=%d family=%v", books, direction, record.ModelFamily)
			}
			if record.ModelState.Mask != wantMask {
				t.Fatalf("books=%d direction=%d mask=%#x, want %#x", books, direction, record.ModelState.Mask, wantMask)
			}
			if got, ok := record.ModelState.Get(ModelStateConnections); !ok || got != uint32(books) {
				t.Fatalf("books selector=%d/%v, want %d/true", got, ok, books)
			}
			if got, ok := record.ModelState.Get(ModelStateOrientation); !ok || got != uint32(direction) {
				t.Fatalf("direction selector=%d/%v, want %d/true", got, ok, direction)
			}
		}
	}

	invalid := []SourceState{
		sourceState("minecraft:chiseled_bookshelf", intState("books_stored", -1), intState("direction", 0)),
		sourceState("minecraft:chiseled_bookshelf", intState("books_stored", 64), intState("direction", 0)),
		sourceState("minecraft:chiseled_bookshelf", intState("books_stored", 0), intState("direction", -1)),
		sourceState("minecraft:chiseled_bookshelf", intState("books_stored", 0), intState("direction", 4)),
		sourceState("minecraft:chiseled_bookshelf", byteState("books_stored", 0), intState("direction", 0)),
		sourceState("minecraft:chiseled_bookshelf", intState("books_stored", 0), byteState("direction", 0)),
		sourceState("minecraft:chiseled_bookshelf", intState("minecraft:books_stored", 0), intState("direction", 0)),
		sourceState("minecraft:chiseled_bookshelf", intState("books_stored", 0), intState("minecraft:direction", 0)),
		sourceState("minecraft:chiseled_bookshelf", intState("books_stored", 0)),
		sourceState("minecraft:chiseled_bookshelf", intState("books_stored", 0), intState("direction", 0), intState("extra", 0)),
	}
	for index, state := range invalid {
		if _, err := classifyRecord(state); err == nil {
			t.Errorf("invalid selector fixture %d was accepted", index)
		}
	}

	unrelated, err := classifyRecord(sourceState(
		"minecraft:bookshelf",
		intState("books_stored", 1),
		intState("direction", 2),
	))
	if err != nil {
		t.Fatalf("classify unrelated shelf: %v", err)
	}
	if unrelated.ModelFamily == ModelFamilyChiseledBookshelf {
		t.Fatal("non-exact bookshelf name entered chiseled family")
	}
}

func TestBeeHousingClassificationRequiresExactOrderIndependentTypedSelectors(t *testing.T) {
	const wantMask = uint8(1<<(ModelStateOrientation-1) | 1<<(ModelStateGrowth-1))
	for _, name := range []string{"minecraft:bee_nest", "minecraft:beehive"} {
		for honey := int32(0); honey < 6; honey++ {
			for direction := int32(0); direction < 4; direction++ {
				for _, properties := range [][]StateProperty{
					{intState("direction", direction), intState("honey_level", honey)},
					{intState("honey_level", honey), intState("direction", direction)},
				} {
					record, err := classifyRecord(sourceState(name, properties...))
					if err != nil {
						t.Fatalf("%s honey=%d direction=%d: %v", name, honey, direction, err)
					}
					if record.ModelFamily != ModelFamilyCube || record.ContributorRole != ContributorPrimary {
						t.Fatalf("%s honey=%d direction=%d family/role=%v/%v", name, honey, direction, record.ModelFamily, record.ContributorRole)
					}
					if record.ModelState.Mask != wantMask {
						t.Fatalf("%s honey=%d direction=%d mask=%#x, want %#x", name, honey, direction, record.ModelState.Mask, wantMask)
					}
					if got, ok := record.ModelState.Get(ModelStateOrientation); !ok || got != uint32(direction) {
						t.Fatalf("%s direction projection=%d/%v, want %d/true", name, got, ok, direction)
					}
					if got, ok := record.ModelState.Get(ModelStateGrowth); !ok || got != uint32(honey) {
						t.Fatalf("%s honey projection=%d/%v, want %d/true", name, got, ok, honey)
					}
				}
			}
		}
	}

	for index, state := range []SourceState{
		sourceState("minecraft:bee_nest", intState("direction", -1), intState("honey_level", 0)),
		sourceState("minecraft:bee_nest", intState("direction", 4), intState("honey_level", 0)),
		sourceState("minecraft:bee_nest", intState("direction", 0), intState("honey_level", -1)),
		sourceState("minecraft:bee_nest", intState("direction", 0), intState("honey_level", 6)),
		sourceState("minecraft:bee_nest", byteState("direction", 0), intState("honey_level", 0)),
		sourceState("minecraft:bee_nest", intState("direction", 0), byteState("honey_level", 0)),
		sourceState("minecraft:bee_nest", intState("minecraft:direction", 0), intState("honey_level", 0)),
		sourceState("minecraft:bee_nest", intState("direction", 0), intState("minecraft:honey_level", 0)),
		sourceState("minecraft:bee_nest", intState("direction", 0)),
		sourceState("minecraft:bee_nest", intState("direction", 0), intState("honey_level", 0), intState("extra", 0)),
	} {
		if _, err := classifyRecord(state); err == nil {
			t.Errorf("invalid bee selector fixture %d was accepted", index)
		}
	}

	unrelated, err := classifyRecord(sourceState(
		"minecraft:honey_block",
		intState("direction", 0),
		intState("honey_level", 5),
	))
	if err != nil {
		t.Fatalf("classify unrelated honey block: %v", err)
	}
	if unrelated.ModelFamily == ModelFamilyCube && unrelated.ModelState.Mask == wantMask {
		t.Fatal("unrelated honey block entered the exact bee-housing family")
	}
}

func TestShelfClassificationRequiresExactOrderIndependentTypedSelectors(t *testing.T) {
	const wantMask = uint8(1<<(ModelStateOrientation-1) | 1<<(ModelStateGrowth-1) | 1<<(ModelStateFlags-1))
	directions := []string{"south", "west", "north", "east"}
	for direction, name := range directions {
		for powered := byte(0); powered < 2; powered++ {
			for shelfType := int32(0); shelfType < 4; shelfType++ {
				for _, properties := range [][]StateProperty{
					{stringState("minecraft:cardinal_direction", name), byteState("powered_bit", powered), intState("powered_shelf_type", shelfType)},
					{intState("powered_shelf_type", shelfType), stringState("minecraft:cardinal_direction", name), byteState("powered_bit", powered)},
				} {
					record, err := classifyRecord(sourceState("minecraft:oak_shelf", properties...))
					if err != nil {
						t.Fatalf("direction=%s powered=%d type=%d: %v", name, powered, shelfType, err)
					}
					if record.ModelFamily != ModelFamilyCuboid || record.ContributorRole != ContributorPrimary {
						t.Fatalf("direction=%s powered=%d type=%d family/role=%v/%v", name, powered, shelfType, record.ModelFamily, record.ContributorRole)
					}
					if record.ModelState.Mask != wantMask {
						t.Fatalf("direction=%s powered=%d type=%d mask=%#x, want %#x", name, powered, shelfType, record.ModelState.Mask, wantMask)
					}
					if got, ok := record.ModelState.Get(ModelStateOrientation); !ok || got != uint32(direction) {
						t.Fatalf("direction projection=%d/%v, want %d/true", got, ok, direction)
					}
					if got, ok := record.ModelState.Get(ModelStateGrowth); !ok || got != uint32(shelfType) {
						t.Fatalf("shelf-type projection=%d/%v, want %d/true", got, ok, shelfType)
					}
					wantFlags := uint32(0)
					if powered != 0 {
						wantFlags = modelFlagPowered
					}
					if got, ok := record.ModelState.Get(ModelStateFlags); !ok || got != wantFlags {
						t.Fatalf("powered projection=%d/%v, want %d/true", got, ok, wantFlags)
					}
				}
			}
		}
	}

	for index, state := range []SourceState{
		sourceState("minecraft:oak_shelf", stringState("minecraft:cardinal_direction", "up"), byteState("powered_bit", 0), intState("powered_shelf_type", 0)),
		sourceState("minecraft:oak_shelf", stringState("minecraft:cardinal_direction", "south"), byteState("powered_bit", 2), intState("powered_shelf_type", 0)),
		sourceState("minecraft:oak_shelf", stringState("minecraft:cardinal_direction", "south"), byteState("powered_bit", 0), intState("powered_shelf_type", -1)),
		sourceState("minecraft:oak_shelf", stringState("minecraft:cardinal_direction", "south"), byteState("powered_bit", 0), intState("powered_shelf_type", 4)),
		sourceState("minecraft:oak_shelf", stringState("cardinal_direction", "south"), byteState("powered_bit", 0), intState("powered_shelf_type", 0)),
		sourceState("minecraft:oak_shelf", stringState("minecraft:cardinal_direction", "south"), intState("powered_bit", 0), intState("powered_shelf_type", 0)),
		sourceState("minecraft:oak_shelf", stringState("minecraft:cardinal_direction", "south"), byteState("powered_bit", 0), byteState("powered_shelf_type", 0)),
		sourceState("minecraft:oak_shelf", stringState("minecraft:cardinal_direction", "south"), byteState("powered_bit", 0)),
		sourceState("minecraft:oak_shelf", stringState("minecraft:cardinal_direction", "south"), byteState("powered_bit", 0), intState("powered_shelf_type", 0), intState("extra", 0)),
	} {
		if _, err := classifyRecord(state); err == nil {
			t.Errorf("invalid shelf selector fixture %d was accepted", index)
		}
	}

	unrelated, err := classifyRecord(sourceState(
		"minecraft:bookshelf",
		stringState("minecraft:cardinal_direction", "south"),
		byteState("powered_bit", 0),
		intState("powered_shelf_type", 0),
	))
	if err != nil {
		t.Fatalf("classify unrelated bookshelf: %v", err)
	}
	if unrelated.ModelFamily == ModelFamilyCuboid && unrelated.ModelState.Mask == wantMask {
		t.Fatal("unrelated bookshelf entered exact shelf family")
	}
}

func exactShelfRecords(t *testing.T) []Record {
	t.Helper()
	families := []struct {
		name string
		base uint32
	}{
		{"minecraft:acacia_shelf", 383},
		{"minecraft:bamboo_shelf", 6513},
		{"minecraft:birch_shelf", 302},
		{"minecraft:cherry_shelf", 14007},
		{"minecraft:crimson_shelf", 13882},
		{"minecraft:dark_oak_shelf", 9131},
		{"minecraft:jungle_shelf", 6045},
		{"minecraft:mangrove_shelf", 5280},
		{"minecraft:oak_shelf", 6897},
		{"minecraft:pale_oak_shelf", 11080},
		{"minecraft:spruce_shelf", 5162},
		{"minecraft:warped_shelf", 5313},
	}
	directions := []struct {
		name  string
		shape uint16
		box   CollisionBox
	}{
		{"south", 18, CollisionBox{MaxX: 100_000_000, MaxY: 100_000_000, MaxZ: 31_250_000}},
		{"west", 19, CollisionBox{MinX: 68_750_000, MaxX: 100_000_000, MaxY: 100_000_000, MaxZ: 100_000_000}},
		{"north", 20, CollisionBox{MinZ: 68_750_000, MaxX: 100_000_000, MaxY: 100_000_000, MaxZ: 100_000_000}},
		{"east", 21, CollisionBox{MaxX: 31_250_000, MaxY: 100_000_000, MaxZ: 100_000_000}},
	}
	records := make([]Record, 0, len(families)*32)
	for _, family := range families {
		for direction, fixture := range directions {
			for powered := byte(0); powered < 2; powered++ {
				for shelfType := int32(0); shelfType < 4; shelfType++ {
					record, err := classifyRecord(sourceState(
						family.name,
						stringState("minecraft:cardinal_direction", fixture.name),
						byteState("powered_bit", powered),
						intState("powered_shelf_type", shelfType),
					))
					if err != nil {
						t.Fatalf("classify %s: %v", family.name, err)
					}
					offset := uint32(direction)*8 + uint32(powered)*4 + uint32(shelfType)
					record.SequentialID = family.base + offset
					record.NetworkHash = 100_000 + record.SequentialID
					record.CollisionSeed = CollisionSeed{
						ShapeID: fixture.shape, Confidence: CollisionConfidenceCollisionOnly,
						Boxes: []CollisionBox{fixture.box},
					}
					finalizeGeometryFacts(&record)
					records = append(records, record)
				}
			}
		}
	}
	return records
}

// Shelves keep partial geometry however their collision faces.
func TestShelfRecordsNeverGainFullFaceGeometry(t *testing.T) {
	for _, record := range exactShelfRecords(t) {
		if record.Flags != 0 || record.FaceCoverage != 0 {
			t.Fatalf("state %d acquired full-face geometry: flags/coverage=%#x/%#x", record.SequentialID, record.Flags, record.FaceCoverage)
		}
	}
}

// Unit collision promotes every bee-housing state to a full opaque cube.
func TestBeeHousingUnitCollisionGainsFullFaceGeometry(t *testing.T) {
	records := make([]Record, 0, 48)
	for _, family := range []struct {
		name string
		base uint32
	}{
		{"minecraft:bee_nest", 10_395},
		{"minecraft:beehive", 12_495},
	} {
		for honey := int32(0); honey < 6; honey++ {
			for direction := int32(0); direction < 4; direction++ {
				record, err := classifyRecord(sourceState(
					family.name,
					intState("honey_level", honey),
					intState("direction", direction),
				))
				if err != nil {
					t.Fatalf("classify %s: %v", family.name, err)
				}
				offset := uint32(honey)*4 + uint32(direction)
				record.SequentialID = family.base + offset
				record.NetworkHash = record.SequentialID + 1
				record.CollisionSeed = CollisionSeed{
					ShapeID:    1,
					Confidence: CollisionConfidenceCollisionOnly,
					Boxes:      []CollisionBox{{MaxX: 100_000_000, MaxY: 100_000_000, MaxZ: 100_000_000}},
				}
				finalizeGeometryFacts(&record)
				records = append(records, record)
			}
		}
	}
	for _, record := range records {
		if record.Flags != flagCubeGeometry|flagOccludesFullFace || record.FaceCoverage != 0x3f {
			t.Fatalf("state %d flags/coverage=%#x/%#x", record.SequentialID, record.Flags, record.FaceCoverage)
		}
	}
}

func TestResinClumpClassificationRequiresExactTypedSelector(t *testing.T) {
	const wantMask = uint8(1 << (ModelStateConnections - 1))
	for mask := int32(0); mask < 64; mask++ {
		record, err := classifyRecord(sourceState(
			"minecraft:resin_clump",
			intState("multi_face_direction_bits", mask),
		))
		if err != nil {
			t.Fatalf("classify mask %d: %v", mask, err)
		}
		if record.ModelFamily != ModelFamilyResinClump {
			t.Fatalf("mask %d family=%v", mask, record.ModelFamily)
		}
		if record.ModelState.Mask != wantMask {
			t.Fatalf("mask %d model-state mask=%#x, want %#x", mask, record.ModelState.Mask, wantMask)
		}
		if got, ok := record.ModelState.Get(ModelStateConnections); !ok || got != uint32(mask) {
			t.Fatalf("mask %d connections=%d/%v", mask, got, ok)
		}
	}

	invalid := []SourceState{
		sourceState("minecraft:resin_clump"),
		sourceState("minecraft:resin_clump", intState("multi_face_direction_bits", -1)),
		sourceState("minecraft:resin_clump", intState("multi_face_direction_bits", 64)),
		sourceState("minecraft:resin_clump", byteState("multi_face_direction_bits", 1)),
		sourceState("minecraft:resin_clump", StateProperty{Name: "multi_face_direction_bits", Value: TypedScalar{Kind: ScalarString, String: "1"}}),
		sourceState("minecraft:resin_clump", intState("minecraft:multi_face_direction_bits", 1)),
		sourceState("minecraft:resin_clump", intState("direction_bits", 1)),
		sourceState("minecraft:resin_clump", intState("multi_face_direction_bits", 1), intState("extra", 0)),
	}
	for index, state := range invalid {
		if _, err := classifyRecord(state); err == nil {
			t.Errorf("invalid selector fixture %d was accepted", index)
		}
	}

	unrelated, err := classifyRecord(sourceState(
		"minecraft:resin_block",
		intState("multi_face_direction_bits", 1),
	))
	if err != nil {
		t.Fatalf("classify unrelated resin block: %v", err)
	}
	if unrelated.ModelFamily == ModelFamilyResinClump {
		t.Fatal("non-exact resin name entered resin-clump family")
	}
}

func TestCactusClassificationRequiresExactTypedAge(t *testing.T) {
	const wantMask = uint8(1 << (ModelStateGrowth - 1))
	for age := int32(0); age < 16; age++ {
		record, err := classifyRecord(sourceState("minecraft:cactus", intState("age", age)))
		if err != nil {
			t.Fatalf("classify age %d: %v", age, err)
		}
		if record.ModelFamily != ModelFamilyCuboid || record.ContributorRole != ContributorPrimary {
			t.Fatalf("age %d family/role=%v/%v", age, record.ModelFamily, record.ContributorRole)
		}
		if record.ModelState.Mask != wantMask {
			t.Fatalf("age %d model-state mask=%#x, want %#x", age, record.ModelState.Mask, wantMask)
		}
		if got, ok := record.ModelState.Get(ModelStateGrowth); !ok || got != uint32(age) {
			t.Fatalf("age %d growth=%d/%v", age, got, ok)
		}
	}

	invalid := []SourceState{
		sourceState("minecraft:cactus"),
		sourceState("minecraft:cactus", intState("age", -1)),
		sourceState("minecraft:cactus", intState("age", 16)),
		sourceState("minecraft:cactus", byteState("age", 1)),
		sourceState("minecraft:cactus", StateProperty{Name: "age", Value: TypedScalar{Kind: ScalarString, String: "1"}}),
		sourceState("minecraft:cactus", intState("minecraft:age", 1)),
		sourceState("minecraft:cactus", intState("growth", 1)),
		sourceState("minecraft:cactus", intState("age", 1), intState("extra", 0)),
		sourceState("minecraft:cactus", intState("age", 1), intState("age", 1)),
	}
	for index, state := range invalid {
		if _, err := classifyRecord(state); err == nil {
			t.Errorf("invalid cactus selector fixture %d was accepted", index)
		}
	}

	unrelated, err := classifyRecord(sourceState("minecraft:chorus_flower", intState("age", 1)))
	if err != nil {
		t.Fatalf("classify unrelated age-bearing block: %v", err)
	}
	if unrelated.ModelFamily == ModelFamilyCuboid {
		t.Fatal("non-exact cactus name entered cactus cuboid family")
	}
}

func TestCakeClassificationRequiresExactTypedBiteCounter(t *testing.T) {
	const wantMask = uint8(1 << (ModelStateGrowth - 1))
	for bite := int32(0); bite < 7; bite++ {
		record, err := classifyRecord(sourceState("minecraft:cake", intState("bite_counter", bite)))
		if err != nil {
			t.Fatalf("classify bite %d: %v", bite, err)
		}
		if record.ModelFamily != ModelFamilyCuboid || record.ContributorRole != ContributorPrimary {
			t.Fatalf("bite %d family/role=%v/%v", bite, record.ModelFamily, record.ContributorRole)
		}
		if record.ModelState.Mask != wantMask {
			t.Fatalf("bite %d model-state mask=%#x, want %#x", bite, record.ModelState.Mask, wantMask)
		}
		if got, ok := record.ModelState.Get(ModelStateGrowth); !ok || got != uint32(bite) {
			t.Fatalf("bite %d growth=%d/%v", bite, got, ok)
		}
	}

	invalid := []SourceState{
		sourceState("minecraft:cake"),
		sourceState("minecraft:cake", intState("bite_counter", -1)),
		sourceState("minecraft:cake", intState("bite_counter", 7)),
		sourceState("minecraft:cake", byteState("bite_counter", 1)),
		sourceState("minecraft:cake", StateProperty{Name: "bite_counter", Value: TypedScalar{Kind: ScalarString, String: "1"}}),
		sourceState("minecraft:cake", intState("minecraft:bite_counter", 1)),
		sourceState("minecraft:cake", intState("bites", 1)),
		sourceState("minecraft:cake", intState("bite_counter", 1), intState("extra", 0)),
		sourceState("minecraft:cake", intState("bite_counter", 1), intState("bite_counter", 1)),
	}
	for index, state := range invalid {
		if _, err := classifyRecord(state); err == nil {
			t.Errorf("invalid cake selector fixture %d was accepted", index)
		}
	}

	unrelated, err := classifyRecord(sourceState("minecraft:candle_cake", intState("bite_counter", 1)))
	if err != nil {
		t.Fatalf("classify unrelated cake: %v", err)
	}
	if unrelated.ModelFamily == ModelFamilyCuboid {
		t.Fatal("non-exact cake name entered cake cuboid family")
	}
}

func TestFarmlandClassificationRequiresExactTypedMoisture(t *testing.T) {
	const wantMask = uint8(1 << (ModelStateGrowth - 1))
	for amount := int32(0); amount < 8; amount++ {
		record, err := classifyRecord(sourceState("minecraft:farmland", intState("moisturized_amount", amount)))
		if err != nil {
			t.Fatalf("classify amount %d: %v", amount, err)
		}
		if record.ModelFamily != ModelFamilyCuboid || record.ContributorRole != ContributorPrimary {
			t.Fatalf("amount %d family/role=%v/%v", amount, record.ModelFamily, record.ContributorRole)
		}
		if record.ModelState.Mask != wantMask {
			t.Fatalf("amount %d model-state mask=%#x, want %#x", amount, record.ModelState.Mask, wantMask)
		}
		if got, ok := record.ModelState.Get(ModelStateGrowth); !ok || got != uint32(amount) {
			t.Fatalf("amount %d growth=%d/%v", amount, got, ok)
		}
	}

	invalid := []SourceState{
		sourceState("minecraft:farmland"),
		sourceState("minecraft:farmland", intState("moisturized_amount", -1)),
		sourceState("minecraft:farmland", intState("moisturized_amount", 8)),
		sourceState("minecraft:farmland", byteState("moisturized_amount", 1)),
		sourceState("minecraft:farmland", StateProperty{Name: "moisturized_amount", Value: TypedScalar{Kind: ScalarString, String: "1"}}),
		sourceState("minecraft:farmland", intState("minecraft:moisturized_amount", 1)),
		sourceState("minecraft:farmland", intState("moisture", 1)),
		sourceState("minecraft:farmland", intState("moisturized_amount", 1), intState("extra", 0)),
		sourceState("minecraft:farmland", intState("moisturized_amount", 1), intState("moisturized_amount", 1)),
	}
	for index, state := range invalid {
		if _, err := classifyRecord(state); err == nil {
			t.Errorf("invalid farmland selector fixture %d was accepted", index)
		}
	}

	unrelated, err := classifyRecord(sourceState("minecraft:dirt_with_roots", intState("moisturized_amount", 1)))
	if err != nil {
		t.Fatalf("classify unrelated block: %v", err)
	}
	if unrelated.ModelFamily == ModelFamilyCuboid {
		t.Fatal("non-exact farmland name entered farmland cuboid family")
	}
}

func TestMultifaceFamiliesPreserveEveryProtocol1001DirectionMaskSeparately(t *testing.T) {
	for _, fixture := range []struct {
		name       string
		wantFamily ModelFamily
	}{
		{"minecraft:glow_lichen", ModelFamily(33)},
		{"minecraft:sculk_vein", ModelFamily(34)},
	} {
		for mask := uint32(0); mask < 64; mask++ {
			record, err := classifyRecord(sourceState(
				fixture.name,
				intState("multi_face_direction_bits", int32(mask)),
			))
			if err != nil {
				t.Fatalf("%s mask %d: classify: %v", fixture.name, mask, err)
			}
			if record.ModelFamily != fixture.wantFamily {
				t.Errorf("%s mask %d: family=%v, want %v", fixture.name, mask, record.ModelFamily, fixture.wantFamily)
			}
			connections, ok := record.ModelState.Get(ModelStateConnections)
			if !ok || connections != mask {
				t.Errorf("%s mask %d: connections=(%d, %t)", fixture.name, mask, connections, ok)
			}
			if record.Flags&(flagCubeGeometry|flagOccludesFullFace) != 0 || record.FaceCoverage != 0 {
				t.Errorf("%s mask %d: multiface acquired full-block geometry/occlusion: flags=%#x coverage=%#x", fixture.name, mask, record.Flags, record.FaceCoverage)
			}
		}
	}
}

func TestStairSelectorUsesCanonicalLogicalFacingAndUpsideDown(t *testing.T) {
	wantFacing := map[int32]uint32{0: 0, 1: 1, 2: 2, 3: 3} // south, west, north, east
	for raw, want := range wantFacing {
		for upside := byte(0); upside < 2; upside++ {
			record, err := classifyRecord(sourceState(
				"minecraft:oak_stairs",
				intState("weirdo_direction", raw),
				byteState("upside_down_bit", upside),
			))
			if err != nil {
				t.Fatalf("classify direction=%d upside=%d: %v", raw, upside, err)
			}
			if got, ok := record.ModelState.Get(ModelStateOrientation); !ok || got != want {
				t.Fatalf("direction=%d orientation=%d/%v, want %d/true", raw, got, ok, want)
			}
			if got, ok := record.ModelState.Get(ModelStateHalf); !ok || got != uint32(upside) {
				t.Fatalf("direction=%d upside=%d half=%d/%v", raw, upside, got, ok)
			}
			if record.FaceCoverage != 0 || record.Flags&(flagCubeGeometry|flagOccludesFullFace) != 0 {
				t.Fatalf("direction=%d upside=%d stair was promoted to full coverage: %#x/%#x", raw, upside, record.FaceCoverage, record.Flags)
			}
		}
	}
}

func TestFlowerBedClassificationPreservesGrowthAndOrientation(t *testing.T) {
	for _, name := range []string{"minecraft:wildflowers", "minecraft:pink_petals"} {
		state := sourceState(name,
			intState("growth", 2),
			StateProperty{Name: "minecraft:cardinal_direction", Value: TypedScalar{Kind: ScalarString, String: "east"}},
		)
		record, err := classifyRecord(state)
		if err != nil {
			t.Fatalf("classify %s: %v", name, err)
		}
		if record.ModelFamily != ModelFamilyFlowerBed {
			t.Fatalf("%s family=%v, want FlowerBed", name, record.ModelFamily)
		}
		if got, ok := record.ModelState.Get(ModelStateGrowth); !ok || got != 2 {
			t.Fatalf("%s growth=%d/%v, want 2/true", name, got, ok)
		}
		if got, ok := record.ModelState.Get(ModelStateOrientation); !ok || got != 3 {
			t.Fatalf("%s orientation=%d/%v, want east (3/true)", name, got, ok)
		}
	}
}

func TestFlowerBedCanonicalStateCoverage(t *testing.T) {
	directions := []string{"south", "west", "north", "east"}
	for _, name := range []string{"minecraft:wildflowers", "minecraft:pink_petals"} {
		records := make([]Record, 0, 32)
		states := make(map[string]struct{}, 32)
		selectors := make(map[[2]uint32]struct{}, 32)
		for growth := int32(0); growth < 8; growth++ {
			for _, direction := range directions {
				record, err := classifyRecord(sourceState(name,
					intState("growth", growth),
					StateProperty{Name: "minecraft:cardinal_direction", Value: TypedScalar{Kind: ScalarString, String: direction}},
				))
				if err != nil {
					t.Fatalf("classify %s growth=%d direction=%s: %v", name, growth, direction, err)
				}
				if record.ModelFamily == ModelFamilyCross || record.ModelFamily == ModelFamilyUnknown {
					t.Fatalf("%s growth=%d direction=%s family=%v, want dedicated family", name, growth, direction, record.ModelFamily)
				}
				if record.ModelFamily != ModelFamilyFlowerBed {
					t.Fatalf("%s growth=%d direction=%s family=%v, want FlowerBed", name, growth, direction, record.ModelFamily)
				}
				gotGrowth, hasGrowth := record.ModelState.Get(ModelStateGrowth)
				orientation, hasOrientation := record.ModelState.Get(ModelStateOrientation)
				if !hasGrowth || !hasOrientation {
					t.Fatalf("%s growth=%d direction=%s selector mask=%#x", name, growth, direction, record.ModelState.Mask)
				}
				records = append(records, record)
				states[string(record.StateJSON)] = struct{}{}
				selectors[[2]uint32{gotGrowth, orientation}] = struct{}{}
			}
		}
		if len(records) != 32 || len(states) != 32 || len(selectors) != 32 {
			t.Fatalf("%s records/states/selectors=%d/%d/%d, want 32/32/32", name, len(records), len(states), len(selectors))
		}
	}
}

func TestEncodeBREG1003Canonical(t *testing.T) {
	record, err := classifyRecord(sourceState("minecraft:stone"))
	if err != nil {
		t.Fatalf("classify record: %v", err)
	}
	record.SequentialID = 0
	record.NetworkHash = 0x11223344
	record.Flags = flagCubeGeometry | flagOccludesFullFace
	record.CollisionSeed = CollisionSeed{
		ShapeID:    7,
		Confidence: CollisionConfidenceCollisionOnly,
		Boxes:      []CollisionBox{{MinX: 0, MinY: 0, MinZ: 0, MaxX: 4096, MaxY: 4096, MaxZ: 4096}},
	}
	record.Provenance = ProvenancePMMP | ProvenanceDragonfly | ProvenancePrismarine | ProvenanceValentine

	metadata := RegistryMetadata{
		Protocol:           1001,
		CanonicalNames:     1,
		CanonicalStates:    1,
		ValentineNames:     1,
		ValentineStates:    1,
		ValentineGapNames:  0,
		ValentineGapStates: 0,
	}
	first, err := encodeWithMetadata(metadata, []Record{record})
	if err != nil {
		t.Fatalf("encode: %v", err)
	}
	second, err := encodeWithMetadata(metadata, []Record{record})
	if err != nil {
		t.Fatalf("encode repeat: %v", err)
	}
	if !bytes.Equal(first, second) {
		t.Fatal("BREG1003 encoding is not deterministic")
	}
	if got := string(first[:8]); got != "BREG1003" {
		t.Fatalf("magic = %q", got)
	}
	if got := binary.LittleEndian.Uint32(first[8:12]); got != 1001 {
		t.Fatalf("protocol = %d", got)
	}
	record.CollisionSeed.Boxes[0].MaxX = collisionLocalHaloMax + 1
	if _, err := encodeWithMetadata(metadata, []Record{record}); err == nil || !strings.Contains(err.Error(), "one-block query halo") {
		t.Fatalf("out-of-halo BREG error = %v", err)
	}
}

func TestEncodeBREG1003AcceptsAquaticFamily(t *testing.T) {
	record := testRecord(0, 1)
	record.ModelFamily = ModelFamilyAquatic
	record.Provenance = ProvenancePMMP | ProvenanceDragonfly | ProvenancePrismarine
	if _, err := encode([]Record{record}); err != nil {
		t.Fatalf("encode aquatic family: %v", err)
	}
}

func TestEncodeBREG1003RejectsValentineProvenanceMetadataMismatch(t *testing.T) {
	records := []Record{testRecord(0, 1), testRecord(1, 2)}
	records[0].Name = "minecraft:first"
	records[1].Name = "minecraft:second"
	for i := range records {
		records[i].Provenance = ProvenancePMMP | ProvenanceDragonfly | ProvenancePrismarine | ProvenanceValentine
	}
	metadata := RegistryMetadata{Protocol: 1001, CanonicalNames: 2, CanonicalStates: 2, ValentineNames: 1, ValentineStates: 2, ValentineGapNames: 1}
	if _, err := encodeWithMetadata(metadata, records); err == nil || !strings.Contains(err.Error(), "Valentine provenance name count") {
		t.Fatalf("name mismatch error = %v", err)
	}
	metadata.ValentineNames = 2
	metadata.ValentineGapNames = 0
	metadata.ValentineStates = 1
	metadata.ValentineGapStates = 1
	if _, err := encodeWithMetadata(metadata, records); err == nil || !strings.Contains(err.Error(), "Valentine provenance state count") {
		t.Fatalf("state mismatch error = %v", err)
	}
}

func TestNonCubeFamiliesOverrideLegacySolidFlags(t *testing.T) {
	nonUnit := CollisionSeed{ShapeID: 2, Confidence: CollisionConfidenceCollisionOnly, Boxes: []CollisionBox{{MaxX: 100_000_000, MaxY: 90_000_000, MaxZ: 100_000_000}}}
	for _, family := range []ModelFamily{ModelFamilyStatue, ModelFamilyCuboid} {
		record := Record{ModelFamily: family, Flags: flagCubeGeometry | flagOccludesFullFace, CollisionSeed: nonUnit}
		finalizeGeometryFacts(&record)
		if record.Flags != 0 || record.FaceCoverage != 0 || record.ModelFamily != family {
			t.Fatalf("family %v retained false cube facts: %+v", family, record)
		}
	}
	unit := CollisionSeed{ShapeID: 1, Confidence: CollisionConfidenceCollisionOnly, Boxes: []CollisionBox{{MaxX: 100_000_000, MaxY: 100_000_000, MaxZ: 100_000_000}}}
	record := Record{ModelFamily: ModelFamilyCube, CollisionSeed: unit}
	finalizeGeometryFacts(&record)
	if record.FaceCoverage != 0x3f {
		t.Fatalf("reviewed split cube coverage = %#x", record.FaceCoverage)
	}
}

func TestChiseledBookshelfPromotesReviewedUnitCollisionToSolidFaceFacts(t *testing.T) {
	unit := CollisionSeed{ShapeID: 1, Confidence: CollisionConfidenceCollisionOnly, Boxes: []CollisionBox{{MaxX: 100_000_000, MaxY: 100_000_000, MaxZ: 100_000_000}}}
	record := Record{ModelFamily: ModelFamilyChiseledBookshelf, CollisionSeed: unit}
	finalizeGeometryFacts(&record)
	if record.Flags != flagCubeGeometry|flagOccludesFullFace || record.FaceCoverage != 0x3f {
		t.Fatalf("unit bookshelf facts = flags %#x coverage %#x", record.Flags, record.FaceCoverage)
	}

	record = Record{ModelFamily: ModelFamilyChiseledBookshelf, Flags: flagCubeGeometry | flagOccludesFullFace, FaceCoverage: 0x3f, CollisionSeed: CollisionSeed{ShapeID: 2, Confidence: CollisionConfidenceCollisionOnly, Boxes: []CollisionBox{{MaxX: 100_000_000, MaxY: 99_999_999, MaxZ: 100_000_000}}}}
	finalizeGeometryFacts(&record)
	if record.Flags != 0 || record.FaceCoverage != 0 {
		t.Fatalf("non-unit bookshelf retained solid facts = flags %#x coverage %#x", record.Flags, record.FaceCoverage)
	}
}

func TestRequiredFamilySelectorFlags(t *testing.T) {
	tests := []struct {
		state       SourceState
		orientation uint32
		flags       uint32
	}{
		{sourceState("minecraft:golden_rail", intState("rail_direction", 5), byteState("rail_data_bit", 1)), 5, modelFlagPowered},
		{sourceState("minecraft:stone_button", intState("facing_direction", 3), byteState("button_pressed_bit", 1)), 3, modelFlagPressed},
		{sourceState("minecraft:lever", StateProperty{Name: "lever_direction", Value: TypedScalar{Kind: ScalarString, String: "up_east_west"}}), 6, 0},
		{sourceState("minecraft:oak_hanging_sign", intState("facing_direction", 3), intState("ground_sign_direction", 7), byteState("attached_bit", 1), byteState("hanging", 1)), 55, modelFlagAttached | modelFlagHanging},
		{sourceState("minecraft:red_bed", intState("direction", 2), byteState("head_piece_bit", 1), byteState("occupied_bit", 1)), 2, modelFlagHead | modelFlagOccupied},
		{sourceState("minecraft:oak_fence_gate", intState("direction", 1), byteState("in_wall_bit", 1)), 1, modelFlagInWall},
		{sourceState("minecraft:oak_door", intState("direction", 3), byteState("upper_block_bit", 1)), 3, modelFlagUpper},
		{sourceState("minecraft:test", StateProperty{Name: "cardinal_direction", Value: TypedScalar{Kind: ScalarString, String: "east"}}), 3, 0},
		{sourceState("minecraft:torch", StateProperty{Name: "torch_facing_direction", Value: TypedScalar{Kind: ScalarString, String: "south"}}), 4, 0},
	}
	for _, test := range tests {
		record, err := classifyRecord(test.state)
		if err != nil {
			t.Fatalf("classify %s: %v", test.state.Name, err)
		}
		if got, ok := record.ModelState.Get(ModelStateOrientation); !ok || got != test.orientation {
			t.Errorf("%s orientation = %d/%v, want %d", test.state.Name, got, ok, test.orientation)
		}
		if test.flags != 0 {
			if got, ok := record.ModelState.Get(ModelStateFlags); !ok || got != test.flags {
				t.Errorf("%s flags = %#x/%v, want %#x", test.state.Name, got, ok, test.flags)
			}
		}
	}
}

func TestSignSelectorsAreModeDependentAndOrderIndependent(t *testing.T) {
	const signMask = uint8(1 << (ModelStateOrientation - 1))
	const hangingMask = signMask | uint8(1<<(ModelStateFlags-1))

	for rotation := uint32(0); rotation < 16; rotation++ {
		record, err := classifyRecord(sourceState(
			"minecraft:standing_sign",
			intState("ground_sign_direction", int32(rotation)),
		))
		if err != nil {
			t.Fatalf("classify standing rotation %d: %v", rotation, err)
		}
		if record.ModelState.Mask != signMask {
			t.Fatalf("standing rotation %d mask = %#x, want %#x", rotation, record.ModelState.Mask, signMask)
		}
		if got, ok := record.ModelState.Get(ModelStateOrientation); !ok || got != rotation {
			t.Fatalf("standing rotation %d selector = %d/%v", rotation, got, ok)
		}
	}

	for facing := uint32(0); facing < 6; facing++ {
		record, err := classifyRecord(sourceState(
			"minecraft:wall_sign",
			intState("facing_direction", int32(facing)),
		))
		if err != nil {
			t.Fatalf("classify wall facing %d: %v", facing, err)
		}
		if record.ModelState.Mask != signMask {
			t.Fatalf("wall facing %d mask = %#x, want %#x", facing, record.ModelState.Mask, signMask)
		}
		if got, ok := record.ModelState.Get(ModelStateOrientation); !ok || got != facing {
			t.Fatalf("wall facing %d selector = %d/%v", facing, got, ok)
		}
	}

	for attached := uint32(0); attached < 2; attached++ {
		for hanging := uint32(0); hanging < 2; hanging++ {
			for rotation := uint32(0); rotation < 16; rotation++ {
				for facing := uint32(0); facing < 6; facing++ {
					properties := []StateProperty{
						byteState("hanging", byte(hanging)),
						intState("ground_sign_direction", int32(rotation)),
						byteState("attached_bit", byte(attached)),
						intState("facing_direction", int32(facing)),
					}
					record, err := classifyRecord(sourceState("minecraft:oak_hanging_sign", properties...))
					if err != nil {
						t.Fatalf("classify hanging selector %d/%d/%d/%d: %v", attached, hanging, rotation, facing, err)
					}
					if record.ModelState.Mask != hangingMask {
						t.Fatalf("hanging selector %d/%d/%d/%d mask = %#x, want %#x", attached, hanging, rotation, facing, record.ModelState.Mask, hangingMask)
					}
					wantOrientation := rotation | (facing << 4)
					if got, ok := record.ModelState.Get(ModelStateOrientation); !ok || got != wantOrientation {
						t.Fatalf("hanging selector %d/%d/%d/%d orientation = %d/%v, want %d", attached, hanging, rotation, facing, got, ok, wantOrientation)
					}
					wantFlags := attached*modelFlagAttached | hanging*modelFlagHanging
					if got, ok := record.ModelState.Get(ModelStateFlags); !ok || got != wantFlags {
						t.Fatalf("hanging selector %d/%d/%d/%d flags = %#x/%v, want %#x", attached, hanging, rotation, facing, got, ok, wantFlags)
					}

					slices.Reverse(properties)
					reversed, err := classifyRecord(sourceState("minecraft:oak_hanging_sign", properties...))
					if err != nil {
						t.Fatalf("classify reversed hanging selector: %v", err)
					}
					if reversed.ModelState != record.ModelState {
						t.Fatalf("property order changed hanging selector: got %+v want %+v", reversed.ModelState, record.ModelState)
					}
				}
			}
		}
	}
}

func TestPressurePlateRedstoneSignalBecomesTypedPressedFlag(t *testing.T) {
	for signal := int32(0); signal <= 15; signal++ {
		state := sourceState(
			"minecraft:wooden_pressure_plate",
			intState("redstone_signal", signal),
		)
		record, err := classifyRecord(state)
		if err != nil {
			t.Fatalf("classify signal %d: %v", signal, err)
		}
		if record.ModelFamily != ModelFamilyPressurePlate {
			t.Fatalf("signal %d family = %v", signal, record.ModelFamily)
		}
		want := uint32(0)
		if signal != 0 {
			want = modelFlagPressed
		}
		if got, ok := record.ModelState.Get(ModelStateFlags); !ok || got != want {
			t.Errorf("signal %d flags = %#x/%v, want %#x/present", signal, got, ok, want)
		}
	}
}

func TestRedstoneSignalSelectorIsPressurePlateScoped(t *testing.T) {
	record, err := classifyRecord(sourceState("minecraft:test", intState("redstone_signal", 15)))
	if err != nil {
		t.Fatalf("classify unrelated redstone state: %v", err)
	}
	if got, ok := record.ModelState.Get(ModelStateFlags); ok {
		t.Fatalf("unrelated redstone signal leaked typed flags %#x", got)
	}
}

func TestPressurePlateRejectsRedstoneSignalOutsideTypedDomain(t *testing.T) {
	for _, signal := range []int32{-1, 16} {
		_, err := classifyRecord(sourceState(
			"minecraft:wooden_pressure_plate",
			intState("redstone_signal", signal),
		))
		if err == nil {
			t.Fatalf("signal %d unexpectedly classified", signal)
		}
	}
}

func TestClassifyRecordCanonicalPropertyOrder(t *testing.T) {
	properties := []StateProperty{
		intState("direction", 1),
		intState("facing_direction", 2),
		byteState("upper_block_bit", 1),
	}
	forward, err := classifyRecord(sourceState("minecraft:test", properties...))
	if err != nil {
		t.Fatalf("classify forward: %v", err)
	}
	slices.Reverse(properties)
	reverse, err := classifyRecord(sourceState("minecraft:test", properties...))
	if err != nil {
		t.Fatalf("classify reverse: %v", err)
	}
	if forward.ModelState != reverse.ModelState || !bytes.Equal(forward.StateJSON, reverse.StateJSON) {
		t.Fatalf("classification depends on property order: %+v vs %+v", forward.ModelState, reverse.ModelState)
	}
}

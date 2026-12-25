package main

import (
	"bytes"
	"crypto/sha256"
	"encoding/binary"
	"encoding/json"
	"fmt"
	"io"
	"math"
	"sort"
)

const (
	physicsRecordCount  = 16_913
	maxPhysicsBoxes     = 32
	defaultFrictionQ1E8 = 60_000_000
	defaultSpeedQ1E8    = 100_000_000
	// soulSandSpeedQ1E8 is the pinned bedsim v0.1.3 grounded movement-speed
	// multiplier for "minecraft:soul_sand" (simulation.go: `mSpeed *= 0.543`),
	// applied at the same point in the force law that crates/sim applies this
	// factor. bedsim is this repository's selected Bedrock movement authority.
	// The Java Edition value is 0.4 and must not be substituted for it.
	soulSandSpeedQ1E8 = 54_300_000
	// Vanilla stuck-block move multipliers (horizontal, vertical) for sweet
	// berry bushes and powder snow.
	berryBushSlowdownHorizontalQ1E8  = 80_000_000
	berryBushSlowdownVerticalQ1E8    = 75_000_000
	powderSnowSlowdownHorizontalQ1E8 = 90_000_000
	powderSnowSlowdownVerticalQ1E8   = 150_000_000
)

const (
	physicsFlagClimbable uint8 = 1 << iota
	physicsFlagWater
	physicsFlagLava
	physicsFlagCobweb
	physicsFlagPowderSnow
	physicsFlagScaffolding
	physicsFlagPassable
	physicsFlagReserved
)

type SurfaceResponse uint8

const (
	SurfaceNone SurfaceResponse = iota
	SurfaceSlime
	SurfaceBed
	SurfaceHoney
	SurfaceSoulSand
	SurfaceBubbleUp
	SurfaceBubbleDown
)

type PhysicsRecord struct {
	SequentialID        uint32
	NetworkHash         uint32
	Boxes               []CollisionBox
	FrictionQ1E8        uint32
	HorizontalSpeedQ1E8 uint32
	VerticalSpeedQ1E8   uint32
	FluidHeightQ1E8     int32
	Flags               uint8
	SurfaceResponse     SurfaceResponse
	MovementSemantics   MovementSemantics
}

type physicsBehavior uint8

const (
	behaviorBed physicsBehavior = iota + 1
	behaviorBubble
	behaviorClimbable
	behaviorCobweb
	behaviorHoney
	behaviorLava
	behaviorPowderSnow
	behaviorScaffolding
	behaviorSlime
	behaviorSoulSand
	behaviorInsideSlowdown
	behaviorWater
)

type reviewedPhysicsOverride struct {
	Name       string
	Behavior   physicsBehavior
	StateCount int
}

var reviewedPhysicsOverrides = []reviewedPhysicsOverride{
	{Name: "minecraft:bed", Behavior: behaviorBed, StateCount: 16},
	{Name: "minecraft:bubble_column", Behavior: behaviorBubble, StateCount: 2},
	{Name: "minecraft:cave_vines", Behavior: behaviorClimbable, StateCount: 26},
	{Name: "minecraft:cave_vines_body_with_berries", Behavior: behaviorClimbable, StateCount: 26},
	{Name: "minecraft:cave_vines_head_with_berries", Behavior: behaviorClimbable, StateCount: 26},
	{Name: "minecraft:flowing_lava", Behavior: behaviorLava, StateCount: 16},
	{Name: "minecraft:flowing_water", Behavior: behaviorWater, StateCount: 16},
	{Name: "minecraft:honey_block", Behavior: behaviorHoney, StateCount: 1},
	{Name: "minecraft:ladder", Behavior: behaviorClimbable, StateCount: 6},
	{Name: "minecraft:lava", Behavior: behaviorLava, StateCount: 16},
	{Name: "minecraft:powder_snow", Behavior: behaviorPowderSnow, StateCount: 1},
	{Name: "minecraft:scaffolding", Behavior: behaviorScaffolding, StateCount: 32},
	{Name: "minecraft:slime", Behavior: behaviorSlime, StateCount: 1},
	{Name: "minecraft:soul_sand", Behavior: behaviorSoulSand, StateCount: 1},
	// The state count (growth 0-7) is checked against the block carrier.
	{Name: "minecraft:sweet_berry_bush", Behavior: behaviorInsideSlowdown, StateCount: 8},
	{Name: "minecraft:twisting_vines", Behavior: behaviorClimbable, StateCount: 26},
	{Name: "minecraft:vine", Behavior: behaviorClimbable, StateCount: 16},
	{Name: "minecraft:water", Behavior: behaviorWater, StateCount: 16},
	{Name: "minecraft:web", Behavior: behaviorCobweb, StateCount: 1},
	{Name: "minecraft:weeping_vines", Behavior: behaviorClimbable, StateCount: 26},
}

func fixedPhysicsScalar(value float64) (uint32, error) {
	if math.IsNaN(value) || math.IsInf(value, 0) || value <= 0 {
		return 0, fmt.Errorf("invalid scalar %v", value)
	}
	// PMMP's JSON preserves binary-float noise (for example
	// 0.6000000238418579). Normalize to six reviewed decimal places before
	// encoding the required 1e-8 fixed-point representation.
	normalized := math.Round(value*1_000_000) / 1_000_000
	scaled := math.Round(normalized * 100_000_000)
	if scaled <= 0 || scaled > math.MaxUint32 {
		return 0, fmt.Errorf("scalar %v is outside Q1e8 bounds", value)
	}
	return uint32(scaled), nil
}

func reviewedPhysicsOverrideFor(name string) (reviewedPhysicsOverride, bool) {
	index := sort.Search(len(reviewedPhysicsOverrides), func(index int) bool {
		return reviewedPhysicsOverrides[index].Name >= name
	})
	if index == len(reviewedPhysicsOverrides) || reviewedPhysicsOverrides[index].Name != name {
		return reviewedPhysicsOverride{}, false
	}
	return reviewedPhysicsOverrides[index], true
}

func applyPhysicsOverride(record Record, override reviewedPhysicsOverride, entry *PhysicsRecord) error {
	switch override.Behavior {
	case behaviorWater:
		entry.Flags |= physicsFlagWater | physicsFlagPassable
		entry.Boxes = nil
		entry.FluidHeightQ1E8 = liquidHeight(record)
	case behaviorLava:
		entry.Flags |= physicsFlagLava | physicsFlagPassable
		entry.Boxes = nil
		entry.FluidHeightQ1E8 = liquidHeight(record)
	case behaviorClimbable:
		entry.Flags |= physicsFlagClimbable
	case behaviorCobweb:
		entry.Flags |= physicsFlagCobweb | physicsFlagPassable
		entry.HorizontalSpeedQ1E8 = 25_000_000
		entry.VerticalSpeedQ1E8 = 5_000_000
	case behaviorPowderSnow:
		entry.Flags |= physicsFlagPowderSnow | physicsFlagPassable
		entry.HorizontalSpeedQ1E8 = powderSnowSlowdownHorizontalQ1E8
		entry.VerticalSpeedQ1E8 = powderSnowSlowdownVerticalQ1E8
	case behaviorScaffolding:
		entry.Flags |= physicsFlagScaffolding
	case behaviorSlime:
		entry.SurfaceResponse = SurfaceSlime
	case behaviorHoney:
		entry.SurfaceResponse = SurfaceHoney
	case behaviorInsideSlowdown:
		entry.Flags |= physicsFlagPassable
		entry.HorizontalSpeedQ1E8 = berryBushSlowdownHorizontalQ1E8
		entry.VerticalSpeedQ1E8 = berryBushSlowdownVerticalQ1E8
	case behaviorSoulSand:
		entry.HorizontalSpeedQ1E8 = soulSandSpeedQ1E8
		entry.SurfaceResponse = SurfaceSoulSand
	case behaviorBubble:
		dragDown, err := strictBubbleDragDown(record.StateJSON)
		if err != nil {
			return err
		}
		entry.Flags |= physicsFlagWater | physicsFlagPassable
		entry.Boxes = nil
		entry.FluidHeightQ1E8 = defaultSpeedQ1E8
		if dragDown {
			entry.SurfaceResponse = SurfaceBubbleDown
		} else {
			entry.SurfaceResponse = SurfaceBubbleUp
		}
	case behaviorBed:
		entry.SurfaceResponse = SurfaceBed
	default:
		return fmt.Errorf("unknown reviewed behavior %d", override.Behavior)
	}
	return nil
}

func liquidHeight(record Record) int32 {
	depth, ok := record.ModelState.Get(ModelStateLiquidDepth)
	if !ok {
		return defaultSpeedQ1E8
	}
	if depth >= 8 {
		return defaultSpeedQ1E8
	}
	return int32((8 - depth) * defaultSpeedQ1E8 / 9)
}

func strictBubbleDragDown(state []byte) (bool, error) {
	decoder := json.NewDecoder(bytes.NewReader(state))
	token, err := decoder.Token()
	if err != nil || token != json.Delim('{') {
		return false, fmt.Errorf("drag_down state is malformed")
	}
	seen := make(map[string]struct{})
	var dragDown *bool
	for decoder.More() {
		keyToken, err := decoder.Token()
		if err != nil {
			return false, fmt.Errorf("drag_down state key is malformed")
		}
		key, ok := keyToken.(string)
		if !ok {
			return false, fmt.Errorf("drag_down state key is not a string")
		}
		if _, duplicate := seen[key]; duplicate {
			return false, fmt.Errorf("drag_down state contains duplicate fact %q", key)
		}
		seen[key] = struct{}{}
		var scalar struct {
			Type  string          `json:"type"`
			Value json.RawMessage `json:"value"`
		}
		if err := decoder.Decode(&scalar); err != nil {
			return false, fmt.Errorf("drag_down fact is malformed: %w", err)
		}
		if key != "drag_down" {
			return false, fmt.Errorf("drag_down state contains unknown fact %q", key)
		}
		if scalar.Type != "byte" {
			return false, fmt.Errorf("drag_down fact has unknown type %q", scalar.Type)
		}
		var value int
		if err := json.Unmarshal(scalar.Value, &value); err != nil || (value != 0 && value != 1) {
			return false, fmt.Errorf("drag_down fact must be byte 0 or 1")
		}
		resolved := value == 1
		dragDown = &resolved
	}
	if _, err := decoder.Token(); err != nil {
		return false, fmt.Errorf("drag_down state object is unterminated")
	}
	var trailing any
	if err := decoder.Decode(&trailing); err != io.EOF {
		return false, fmt.Errorf("drag_down state has trailing values")
	}
	if dragDown == nil {
		return false, fmt.Errorf("drag_down fact is missing")
	}
	return *dragDown, nil
}

// encodePhysicsRegistryForProtocol binds the records to breg and stamps an explicit wire protocol.
func encodePhysicsRegistryForProtocol(breg []byte, records []PhysicsRecord, expectedCount int, protocol uint32) ([]byte, error) {
	if len(records) != expectedCount {
		return nil, fmt.Errorf("physics record count %d does not match expected %d", len(records), expectedCount)
	}
	if expectedCount < 0 || expectedCount > maxRecordCount {
		return nil, fmt.Errorf("physics record count %d is outside bounds", expectedCount)
	}
	sorted := append([]PhysicsRecord(nil), records...)
	sort.Slice(sorted, func(i, j int) bool { return sorted[i].SequentialID < sorted[j].SequentialID })
	seenHashes := make(map[uint32]struct{}, len(sorted))
	encoded := make([]byte, 0, physicsRegistryHeaderBytes+len(sorted)*physicsRecordHeaderBytes+32)
	encoded = append(encoded, physicsRegistryHeader...)
	encoded = binary.LittleEndian.AppendUint32(encoded, protocol)
	encoded = binary.LittleEndian.AppendUint32(encoded, uint32(len(sorted)))
	bregDigest := sha256.Sum256(breg)
	encoded = append(encoded, bregDigest[:]...)
	for index, record := range sorted {
		if record.SequentialID != uint32(index) {
			return nil, fmt.Errorf("physics sequential ID %d is not contiguous index %d", record.SequentialID, index)
		}
		if _, exists := seenHashes[record.NetworkHash]; exists {
			return nil, fmt.Errorf("duplicate physics network hash %#x", record.NetworkHash)
		}
		seenHashes[record.NetworkHash] = struct{}{}
		if err := validatePhysicsRecord(record); err != nil {
			return nil, fmt.Errorf("physics sequential ID %d: %w", record.SequentialID, err)
		}
		encoded = binary.LittleEndian.AppendUint32(encoded, record.SequentialID)
		encoded = binary.LittleEndian.AppendUint32(encoded, record.NetworkHash)
		support := uint8(0)
		if protocol == v2259BlockProtocol {
			support = uint8(record.MovementSemantics)
		}
		encoded = append(encoded, byte(len(record.Boxes)), record.Flags, byte(record.SurfaceResponse), support)
		encoded = binary.LittleEndian.AppendUint32(encoded, record.FrictionQ1E8)
		encoded = binary.LittleEndian.AppendUint32(encoded, record.HorizontalSpeedQ1E8)
		encoded = binary.LittleEndian.AppendUint32(encoded, record.VerticalSpeedQ1E8)
		encoded = binary.LittleEndian.AppendUint32(encoded, uint32(record.FluidHeightQ1E8))
		for _, box := range record.Boxes {
			for _, value := range [...]int32{box.MinX, box.MinY, box.MinZ, box.MaxX, box.MaxY, box.MaxZ} {
				encoded = binary.LittleEndian.AppendUint32(encoded, uint32(value))
			}
		}
	}
	digest := sha256.Sum256(encoded)
	return append(encoded, digest[:]...), nil
}

func validatePhysicsRecord(record PhysicsRecord) error {
	if len(record.Boxes) > maxPhysicsBoxes {
		return fmt.Errorf("box count %d exceeds %d", len(record.Boxes), maxPhysicsBoxes)
	}
	if record.Flags&physicsFlagReserved != 0 {
		return fmt.Errorf("unknown flags %#x", record.Flags)
	}
	if record.Flags&physicsFlagWater != 0 && record.Flags&physicsFlagLava != 0 {
		return fmt.Errorf("water and lava flags conflict")
	}
	if record.FrictionQ1E8 == 0 || record.HorizontalSpeedQ1E8 == 0 || record.VerticalSpeedQ1E8 == 0 {
		return fmt.Errorf("friction and speed factors must be non-zero")
	}
	if record.MovementSemantics > maxMovementSemantics {
		return fmt.Errorf("unknown movement semantics %d", record.MovementSemantics)
	}
	if record.SurfaceResponse > SurfaceBubbleDown {
		return fmt.Errorf("unknown surface response %d", record.SurfaceResponse)
	}
	if (record.SurfaceResponse == SurfaceBubbleUp || record.SurfaceResponse == SurfaceBubbleDown) && record.Flags&physicsFlagWater == 0 {
		return fmt.Errorf("bubble response requires water")
	}
	fluid := record.Flags&(physicsFlagWater|physicsFlagLava) != 0
	if fluid != (record.FluidHeightQ1E8 > 0) || record.FluidHeightQ1E8 > defaultSpeedQ1E8 {
		return fmt.Errorf("fluid height does not match fluid flags")
	}
	if fluid && record.Flags&physicsFlagPassable != 0 && len(record.Boxes) != 0 {
		return fmt.Errorf("passable fluid has collision boxes")
	}
	for _, box := range record.Boxes {
		if err := validateCollisionBox(box); err != nil {
			return fmt.Errorf("invalid box: %w", err)
		}
	}
	return nil
}

package main

import (
	"crypto/sha256"
	"encoding/binary"
	"errors"
	"fmt"
	"io"
	"slices"
)

type v2259BlockProjectionManifest struct {
	Schema      string `json:"schema"`
	GameVersion string `json:"game_version"`
	Protocol    uint32 `json:"protocol"`
	Source      struct {
		Module           string `json:"module"`
		SourceLockSHA256 string `json:"source_lock_sha256"`
		CloudburstRef    string `json:"cloudburst_ref"`
	} `json:"source"`
	Allowlist struct {
		Path   string `json:"path"`
		SHA256 string `json:"sha256"`
	} `json:"allowlist"`
	Projection struct {
		States              int      `json:"states"`
		LegacyExactStates   int      `json:"legacy_exact_states"`
		AuthoredStates      int      `json:"authored_states"`
		LegacyReducedStates int      `json:"legacy_reduced_states"`
		TwinStates          int      `json:"twin_states"`
		TwinNames           int      `json:"twin_names"`
		TwinFingerprint     string   `json:"twin_fingerprint"`
		UnresolvedRetail    []string `json:"unresolved_retail"`
		DeniedCount         int      `json:"denied_count"`
		DeniedFingerprint   string   `json:"denied_fingerprint"`
		EducationStates     int      `json:"education_states"`
	} `json:"projection"`
	Output struct {
		Format string `json:"format"`
		Path   string `json:"path"`
		SHA256 string `json:"sha256"`
	} `json:"output"`
	Light struct {
		Format string `json:"format"`
		Path   string `json:"path"`
		SHA256 string `json:"sha256"`
	} `json:"light"`
}

type v2259ProjectionStats struct {
	legacy, reduced, twins, additions, denied, education, authored int
	deniedFingerprint, additionFingerprint                         string
}

// Projection classes recorded per canonical source key.
const (
	v2259ClassDenied byte = iota
	v2259ClassLegacyExact
	v2259ClassAddition
	v2259ClassLegacyReduced
	v2259ClassTwin
	v2259ClassEducation
	v2259ClassAuthored
)

// v2259Projection records, per source index, the projected record, its class,
// and the protocol-1001 record index that supplied its facts (-1 if none).
type v2259Projection struct {
	records []Record
	classes []byte
	facts   []int
}

func projectV2259Blocks(source, legacy []Record, allowed map[string]struct{}) (v2259Projection, v2259ProjectionStats, error) {
	if len(source) != v2259BlockStateCount {
		return v2259Projection{}, v2259ProjectionStats{}, errors.New("v2259 block source count does not match")
	}
	legacyByKey := make(map[string]int, len(legacy))
	for index, record := range legacy {
		if record.Name == retailReservedName {
			continue
		}
		legacyByKey[canonicalRecordKey(record.Name, record.StateJSON)] = index
	}
	projection := v2259Projection{
		records: make([]Record, len(source)), classes: make([]byte, len(source)),
		facts: make([]int, len(source)),
	}
	projected := projection.records
	deniedHash := sha256.New()
	additionHash := sha256.New()
	stats := v2259ProjectionStats{}
	adopt := func(index int, identity Record, legacyIndex int, class byte) {
		facts := legacy[legacyIndex]
		facts.SequentialID, facts.NetworkHash = identity.SequentialID, identity.NetworkHash
		facts.Name, facts.StateJSON = identity.Name, append([]byte(nil), identity.StateJSON...)
		facts.CollisionSeed.Boxes = append([]CollisionBox(nil), facts.CollisionSeed.Boxes...)
		projected[index] = facts
		projection.classes[index], projection.facts[index] = class, legacyIndex
	}
	for index, identity := range source {
		projection.facts[index] = -1
		if record, matched, err := educationRenderRecord(identity); err != nil {
			return v2259Projection{}, v2259ProjectionStats{}, err
		} else if matched {
			projected[index] = record
			projection.classes[index] = v2259ClassEducation
			stats.education++
			continue
		}
		if _, retail := allowed[identity.Name]; retail && (identity.Name == "minecraft:shelf_mushroom" || identity.Name == "minecraft:straw_bed") {
			projected[index] = identity
			projection.classes[index] = v2259ClassAuthored
			stats.authored++
			continue
		}
		unresolved := slices.Contains(v2259UnresolvedRetail, identity.Name)
		key := canonicalRecordKey(identity.Name, identity.StateJSON)
		if old, ok := legacyByKey[key]; ok && !unresolved {
			adopt(index, identity, old, v2259ClassLegacyExact)
			stats.legacy++
			continue
		}
		reduced, err := v2259ReducedState(identity.Name, identity.StateJSON)
		if err != nil {
			return v2259Projection{}, v2259ProjectionStats{}, fmt.Errorf("runtime ID %d: %w", identity.SequentialID, err)
		}
		if old, ok := legacyByKey[canonicalRecordKey(identity.Name, reduced)]; ok && !unresolved {
			adopt(index, identity, old, v2259ClassLegacyReduced)
			stats.reduced++
			continue
		}
		twin, twinned := v2259TwinFor(identity.Name)
		item := identity.Name
		if twinned {
			item = twin.item
		}
		_, retail := allowed[item]
		if !retail || unresolved {
			projected[index] = Record{
				SequentialID: identity.SequentialID, NetworkHash: identity.NetworkHash,
				Name: retailReservedName, StateJSON: reservedStateJSON(identity.SequentialID),
				ContributorRole: ContributorPrimary, Provenance: ProvenanceDragonfly,
			}
			stats.denied++
			writeV2259Fingerprint(deniedHash, identity, key)
			continue
		}
		if twinned {
			old, found := legacyByKey[canonicalRecordKey(twin.twin, reduced)]
			if !found {
				return v2259Projection{}, v2259ProjectionStats{}, fmt.Errorf("reviewed twin %s has no protocol-1001 state for %s %s", twin.twin, identity.Name, reduced)
			}
			adopt(index, identity, old, v2259ClassTwin)
			stats.twins++
			continue
		}
		projected[index] = identity
		projection.classes[index] = v2259ClassAddition
		stats.additions++
		writeV2259Fingerprint(additionHash, identity, key)
	}
	for index := range projected {
		if err := applyFamilyRouting(&projected[index]); err != nil {
			return v2259Projection{}, v2259ProjectionStats{}, err
		}
	}
	stats.deniedFingerprint = fmt.Sprintf("%x", deniedHash.Sum(nil))
	stats.additionFingerprint = fmt.Sprintf("%x", additionHash.Sum(nil))
	return projection, stats, nil
}

func writeV2259Fingerprint(hash io.Writer, identity Record, key string) {
	var raw [8]byte
	binary.LittleEndian.PutUint32(raw[:4], identity.SequentialID)
	binary.LittleEndian.PutUint32(raw[4:], identity.NetworkHash)
	hash.Write(raw[:])
	hash.Write([]byte(key))
	hash.Write([]byte{0})
}

// v2259Twin names the protocol-1001 block whose identical state schema and
// shape supply facts for a retail 1.26.70 block, and the retail item that
// admits it.
type v2259Twin struct{ twin, item string }

// v2259Twins covers every retail 1.26.70 block without a protocol-1001 state.
// Model, collision, light and friction follow the twin; the identity and the
// resource-pack visual name stay the new block's.
var v2259Twins = map[string]v2259Twin{
	"minecraft:black_concrete_double_slab":         {twin: "minecraft:smooth_stone_double_slab", item: "minecraft:black_concrete_slab"},
	"minecraft:black_concrete_slab":                {twin: "minecraft:smooth_stone_slab", item: "minecraft:black_concrete_slab"},
	"minecraft:black_concrete_stairs":              {twin: "minecraft:stone_stairs", item: "minecraft:black_concrete_stairs"},
	"minecraft:black_wool_double_slab":             {twin: "minecraft:smooth_stone_double_slab", item: "minecraft:black_wool_slab"},
	"minecraft:black_wool_slab":                    {twin: "minecraft:smooth_stone_slab", item: "minecraft:black_wool_slab"},
	"minecraft:black_wool_stairs":                  {twin: "minecraft:stone_stairs", item: "minecraft:black_wool_stairs"},
	"minecraft:blue_concrete_double_slab":          {twin: "minecraft:smooth_stone_double_slab", item: "minecraft:blue_concrete_slab"},
	"minecraft:blue_concrete_slab":                 {twin: "minecraft:smooth_stone_slab", item: "minecraft:blue_concrete_slab"},
	"minecraft:blue_concrete_stairs":               {twin: "minecraft:stone_stairs", item: "minecraft:blue_concrete_stairs"},
	"minecraft:blue_wool_double_slab":              {twin: "minecraft:smooth_stone_double_slab", item: "minecraft:blue_wool_slab"},
	"minecraft:blue_wool_slab":                     {twin: "minecraft:smooth_stone_slab", item: "minecraft:blue_wool_slab"},
	"minecraft:blue_wool_stairs":                   {twin: "minecraft:stone_stairs", item: "minecraft:blue_wool_stairs"},
	"minecraft:brittle_ice":                        {twin: "minecraft:frosted_ice", item: "minecraft:brittle_ice"},
	"minecraft:brown_concrete_double_slab":         {twin: "minecraft:smooth_stone_double_slab", item: "minecraft:brown_concrete_slab"},
	"minecraft:brown_concrete_slab":                {twin: "minecraft:smooth_stone_slab", item: "minecraft:brown_concrete_slab"},
	"minecraft:brown_concrete_stairs":              {twin: "minecraft:stone_stairs", item: "minecraft:brown_concrete_stairs"},
	"minecraft:brown_wool_double_slab":             {twin: "minecraft:smooth_stone_double_slab", item: "minecraft:brown_wool_slab"},
	"minecraft:brown_wool_slab":                    {twin: "minecraft:smooth_stone_slab", item: "minecraft:brown_wool_slab"},
	"minecraft:brown_wool_stairs":                  {twin: "minecraft:stone_stairs", item: "minecraft:brown_wool_stairs"},
	"minecraft:calcite_double_slab":                {twin: "minecraft:smooth_stone_double_slab", item: "minecraft:calcite_slab"},
	"minecraft:calcite_pillar":                     {twin: "minecraft:quartz_pillar", item: "minecraft:calcite_pillar"},
	"minecraft:calcite_slab":                       {twin: "minecraft:smooth_stone_slab", item: "minecraft:calcite_slab"},
	"minecraft:calcite_stairs":                     {twin: "minecraft:stone_stairs", item: "minecraft:calcite_stairs"},
	"minecraft:calcite_wall":                       {twin: "minecraft:cobblestone_wall", item: "minecraft:calcite_wall"},
	"minecraft:chiseled_packed_ice":                {twin: "minecraft:stone", item: "minecraft:chiseled_packed_ice"},
	"minecraft:chiseled_soulshale":                 {twin: "minecraft:stone", item: "minecraft:chiseled_soulshale"},
	"minecraft:cyan_concrete_double_slab":          {twin: "minecraft:smooth_stone_double_slab", item: "minecraft:cyan_concrete_slab"},
	"minecraft:cyan_concrete_slab":                 {twin: "minecraft:smooth_stone_slab", item: "minecraft:cyan_concrete_slab"},
	"minecraft:cyan_concrete_stairs":               {twin: "minecraft:stone_stairs", item: "minecraft:cyan_concrete_stairs"},
	"minecraft:cyan_wool_double_slab":              {twin: "minecraft:smooth_stone_double_slab", item: "minecraft:cyan_wool_slab"},
	"minecraft:cyan_wool_slab":                     {twin: "minecraft:smooth_stone_slab", item: "minecraft:cyan_wool_slab"},
	"minecraft:cyan_wool_stairs":                   {twin: "minecraft:stone_stairs", item: "minecraft:cyan_wool_stairs"},
	"minecraft:gray_concrete_double_slab":          {twin: "minecraft:smooth_stone_double_slab", item: "minecraft:gray_concrete_slab"},
	"minecraft:gray_concrete_slab":                 {twin: "minecraft:smooth_stone_slab", item: "minecraft:gray_concrete_slab"},
	"minecraft:gray_concrete_stairs":               {twin: "minecraft:stone_stairs", item: "minecraft:gray_concrete_stairs"},
	"minecraft:gray_wool_double_slab":              {twin: "minecraft:smooth_stone_double_slab", item: "minecraft:gray_wool_slab"},
	"minecraft:gray_wool_slab":                     {twin: "minecraft:smooth_stone_slab", item: "minecraft:gray_wool_slab"},
	"minecraft:gray_wool_stairs":                   {twin: "minecraft:stone_stairs", item: "minecraft:gray_wool_stairs"},
	"minecraft:green_concrete_double_slab":         {twin: "minecraft:smooth_stone_double_slab", item: "minecraft:green_concrete_slab"},
	"minecraft:green_concrete_slab":                {twin: "minecraft:smooth_stone_slab", item: "minecraft:green_concrete_slab"},
	"minecraft:green_concrete_stairs":              {twin: "minecraft:stone_stairs", item: "minecraft:green_concrete_stairs"},
	"minecraft:green_wool_double_slab":             {twin: "minecraft:smooth_stone_double_slab", item: "minecraft:green_wool_slab"},
	"minecraft:green_wool_slab":                    {twin: "minecraft:smooth_stone_slab", item: "minecraft:green_wool_slab"},
	"minecraft:green_wool_stairs":                  {twin: "minecraft:stone_stairs", item: "minecraft:green_wool_stairs"},
	"minecraft:ice_crystal":                        {twin: "minecraft:amethyst_cluster", item: "minecraft:ice_crystal"},
	"minecraft:icicle":                             {twin: "minecraft:pointed_dripstone", item: "minecraft:icicle"},
	"minecraft:light_blue_concrete_double_slab":    {twin: "minecraft:smooth_stone_double_slab", item: "minecraft:light_blue_concrete_slab"},
	"minecraft:light_blue_concrete_slab":           {twin: "minecraft:smooth_stone_slab", item: "minecraft:light_blue_concrete_slab"},
	"minecraft:light_blue_concrete_stairs":         {twin: "minecraft:stone_stairs", item: "minecraft:light_blue_concrete_stairs"},
	"minecraft:light_blue_wool_double_slab":        {twin: "minecraft:smooth_stone_double_slab", item: "minecraft:light_blue_wool_slab"},
	"minecraft:light_blue_wool_slab":               {twin: "minecraft:smooth_stone_slab", item: "minecraft:light_blue_wool_slab"},
	"minecraft:light_blue_wool_stairs":             {twin: "minecraft:stone_stairs", item: "minecraft:light_blue_wool_stairs"},
	"minecraft:light_gray_concrete_double_slab":    {twin: "minecraft:smooth_stone_double_slab", item: "minecraft:light_gray_concrete_slab"},
	"minecraft:light_gray_concrete_slab":           {twin: "minecraft:smooth_stone_slab", item: "minecraft:light_gray_concrete_slab"},
	"minecraft:light_gray_concrete_stairs":         {twin: "minecraft:stone_stairs", item: "minecraft:light_gray_concrete_stairs"},
	"minecraft:light_gray_wool_double_slab":        {twin: "minecraft:smooth_stone_double_slab", item: "minecraft:light_gray_wool_slab"},
	"minecraft:light_gray_wool_slab":               {twin: "minecraft:smooth_stone_slab", item: "minecraft:light_gray_wool_slab"},
	"minecraft:light_gray_wool_stairs":             {twin: "minecraft:stone_stairs", item: "minecraft:light_gray_wool_stairs"},
	"minecraft:lime_concrete_double_slab":          {twin: "minecraft:smooth_stone_double_slab", item: "minecraft:lime_concrete_slab"},
	"minecraft:lime_concrete_slab":                 {twin: "minecraft:smooth_stone_slab", item: "minecraft:lime_concrete_slab"},
	"minecraft:lime_concrete_stairs":               {twin: "minecraft:stone_stairs", item: "minecraft:lime_concrete_stairs"},
	"minecraft:lime_wool_double_slab":              {twin: "minecraft:smooth_stone_double_slab", item: "minecraft:lime_wool_slab"},
	"minecraft:lime_wool_slab":                     {twin: "minecraft:smooth_stone_slab", item: "minecraft:lime_wool_slab"},
	"minecraft:lime_wool_stairs":                   {twin: "minecraft:stone_stairs", item: "minecraft:lime_wool_stairs"},
	"minecraft:magenta_concrete_double_slab":       {twin: "minecraft:smooth_stone_double_slab", item: "minecraft:magenta_concrete_slab"},
	"minecraft:magenta_concrete_slab":              {twin: "minecraft:smooth_stone_slab", item: "minecraft:magenta_concrete_slab"},
	"minecraft:magenta_concrete_stairs":            {twin: "minecraft:stone_stairs", item: "minecraft:magenta_concrete_stairs"},
	"minecraft:magenta_wool_double_slab":           {twin: "minecraft:smooth_stone_double_slab", item: "minecraft:magenta_wool_slab"},
	"minecraft:magenta_wool_slab":                  {twin: "minecraft:smooth_stone_slab", item: "minecraft:magenta_wool_slab"},
	"minecraft:magenta_wool_stairs":                {twin: "minecraft:stone_stairs", item: "minecraft:magenta_wool_stairs"},
	"minecraft:orange_concrete_double_slab":        {twin: "minecraft:smooth_stone_double_slab", item: "minecraft:orange_concrete_slab"},
	"minecraft:orange_concrete_slab":               {twin: "minecraft:smooth_stone_slab", item: "minecraft:orange_concrete_slab"},
	"minecraft:orange_concrete_stairs":             {twin: "minecraft:stone_stairs", item: "minecraft:orange_concrete_stairs"},
	"minecraft:orange_poplar_leaves":               {twin: "minecraft:oak_leaves", item: "minecraft:orange_poplar_leaves"},
	"minecraft:orange_wool_double_slab":            {twin: "minecraft:smooth_stone_double_slab", item: "minecraft:orange_wool_slab"},
	"minecraft:orange_wool_slab":                   {twin: "minecraft:smooth_stone_slab", item: "minecraft:orange_wool_slab"},
	"minecraft:orange_wool_stairs":                 {twin: "minecraft:stone_stairs", item: "minecraft:orange_wool_stairs"},
	"minecraft:packed_ice_brick_double_slab":       {twin: "minecraft:smooth_stone_double_slab", item: "minecraft:packed_ice_brick_slab"},
	"minecraft:packed_ice_brick_slab":              {twin: "minecraft:smooth_stone_slab", item: "minecraft:packed_ice_brick_slab"},
	"minecraft:packed_ice_brick_stairs":            {twin: "minecraft:stone_stairs", item: "minecraft:packed_ice_brick_stairs"},
	"minecraft:packed_ice_brick_wall":              {twin: "minecraft:cobblestone_wall", item: "minecraft:packed_ice_brick_wall"},
	"minecraft:packed_ice_bricks":                  {twin: "minecraft:stone", item: "minecraft:packed_ice_bricks"},
	"minecraft:petrified_oak_double_slab":          {twin: "minecraft:oak_double_slab", item: "minecraft:petrified_oak_slab"},
	"minecraft:petrified_oak_slab":                 {twin: "minecraft:oak_slab", item: "minecraft:petrified_oak_slab"},
	"minecraft:pink_concrete_double_slab":          {twin: "minecraft:smooth_stone_double_slab", item: "minecraft:pink_concrete_slab"},
	"minecraft:pink_concrete_slab":                 {twin: "minecraft:smooth_stone_slab", item: "minecraft:pink_concrete_slab"},
	"minecraft:pink_concrete_stairs":               {twin: "minecraft:stone_stairs", item: "minecraft:pink_concrete_stairs"},
	"minecraft:pink_wool_double_slab":              {twin: "minecraft:smooth_stone_double_slab", item: "minecraft:pink_wool_slab"},
	"minecraft:pink_wool_slab":                     {twin: "minecraft:smooth_stone_slab", item: "minecraft:pink_wool_slab"},
	"minecraft:pink_wool_stairs":                   {twin: "minecraft:stone_stairs", item: "minecraft:pink_wool_stairs"},
	"minecraft:polished_calcite":                   {twin: "minecraft:stone", item: "minecraft:polished_calcite"},
	"minecraft:polished_calcite_brick_double_slab": {twin: "minecraft:smooth_stone_double_slab", item: "minecraft:polished_calcite_brick_slab"},
	"minecraft:polished_calcite_brick_slab":        {twin: "minecraft:smooth_stone_slab", item: "minecraft:polished_calcite_brick_slab"},
	"minecraft:polished_calcite_brick_stairs":      {twin: "minecraft:stone_stairs", item: "minecraft:polished_calcite_brick_stairs"},
	"minecraft:polished_calcite_brick_wall":        {twin: "minecraft:cobblestone_wall", item: "minecraft:polished_calcite_brick_wall"},
	"minecraft:polished_calcite_bricks":            {twin: "minecraft:stone", item: "minecraft:polished_calcite_bricks"},
	"minecraft:polished_calcite_double_slab":       {twin: "minecraft:smooth_stone_double_slab", item: "minecraft:polished_calcite_slab"},
	"minecraft:polished_calcite_slab":              {twin: "minecraft:smooth_stone_slab", item: "minecraft:polished_calcite_slab"},
	"minecraft:polished_calcite_stairs":            {twin: "minecraft:stone_stairs", item: "minecraft:polished_calcite_stairs"},
	"minecraft:polished_calcite_wall":              {twin: "minecraft:cobblestone_wall", item: "minecraft:polished_calcite_wall"},
	"minecraft:poplar_button":                      {twin: "minecraft:wooden_button", item: "minecraft:poplar_button"},
	"minecraft:poplar_door":                        {twin: "minecraft:wooden_door", item: "minecraft:poplar_door"},
	"minecraft:poplar_double_slab":                 {twin: "minecraft:oak_double_slab", item: "minecraft:poplar_slab"},
	"minecraft:poplar_fence":                       {twin: "minecraft:oak_fence", item: "minecraft:poplar_fence"},
	"minecraft:poplar_fence_gate":                  {twin: "minecraft:fence_gate", item: "minecraft:poplar_fence_gate"},
	"minecraft:poplar_hanging_sign":                {twin: "minecraft:oak_hanging_sign", item: "minecraft:poplar_hanging_sign"},
	"minecraft:poplar_log":                         {twin: "minecraft:oak_log", item: "minecraft:poplar_log"},
	"minecraft:poplar_planks":                      {twin: "minecraft:oak_planks", item: "minecraft:poplar_planks"},
	"minecraft:poplar_pressure_plate":              {twin: "minecraft:wooden_pressure_plate", item: "minecraft:poplar_pressure_plate"},
	"minecraft:poplar_sapling":                     {twin: "minecraft:oak_sapling", item: "minecraft:poplar_sapling"},
	"minecraft:poplar_shelf":                       {twin: "minecraft:oak_shelf", item: "minecraft:poplar_shelf"},
	"minecraft:poplar_slab":                        {twin: "minecraft:oak_slab", item: "minecraft:poplar_slab"},
	"minecraft:poplar_stairs":                      {twin: "minecraft:oak_stairs", item: "minecraft:poplar_stairs"},
	"minecraft:poplar_standing_sign":               {twin: "minecraft:standing_sign", item: "minecraft:poplar_sign"},
	"minecraft:poplar_trapdoor":                    {twin: "minecraft:trapdoor", item: "minecraft:poplar_trapdoor"},
	"minecraft:poplar_wall_sign":                   {twin: "minecraft:wall_sign", item: "minecraft:poplar_sign"},
	"minecraft:poplar_wood":                        {twin: "minecraft:oak_wood", item: "minecraft:poplar_wood"},
	"minecraft:purple_concrete_double_slab":        {twin: "minecraft:smooth_stone_double_slab", item: "minecraft:purple_concrete_slab"},
	"minecraft:purple_concrete_slab":               {twin: "minecraft:smooth_stone_slab", item: "minecraft:purple_concrete_slab"},
	"minecraft:purple_concrete_stairs":             {twin: "minecraft:stone_stairs", item: "minecraft:purple_concrete_stairs"},
	"minecraft:purple_wool_double_slab":            {twin: "minecraft:smooth_stone_double_slab", item: "minecraft:purple_wool_slab"},
	"minecraft:purple_wool_slab":                   {twin: "minecraft:smooth_stone_slab", item: "minecraft:purple_wool_slab"},
	"minecraft:purple_wool_stairs":                 {twin: "minecraft:stone_stairs", item: "minecraft:purple_wool_stairs"},
	"minecraft:red_concrete_double_slab":           {twin: "minecraft:smooth_stone_double_slab", item: "minecraft:red_concrete_slab"},
	"minecraft:red_concrete_slab":                  {twin: "minecraft:smooth_stone_slab", item: "minecraft:red_concrete_slab"},
	"minecraft:red_concrete_stairs":                {twin: "minecraft:stone_stairs", item: "minecraft:red_concrete_stairs"},
	"minecraft:red_poplar_leaves":                  {twin: "minecraft:oak_leaves", item: "minecraft:red_poplar_leaves"},
	"minecraft:red_shrub":                          {twin: "minecraft:deadbush", item: "minecraft:red_shrub"},
	"minecraft:red_wool_double_slab":               {twin: "minecraft:smooth_stone_double_slab", item: "minecraft:red_wool_slab"},
	"minecraft:red_wool_slab":                      {twin: "minecraft:smooth_stone_slab", item: "minecraft:red_wool_slab"},
	"minecraft:red_wool_stairs":                    {twin: "minecraft:stone_stairs", item: "minecraft:red_wool_stairs"},
	"minecraft:snow_brick_double_slab":             {twin: "minecraft:smooth_stone_double_slab", item: "minecraft:snow_brick_slab"},
	"minecraft:snow_brick_slab":                    {twin: "minecraft:smooth_stone_slab", item: "minecraft:snow_brick_slab"},
	"minecraft:snow_brick_stairs":                  {twin: "minecraft:stone_stairs", item: "minecraft:snow_brick_stairs"},
	"minecraft:snow_brick_wall":                    {twin: "minecraft:cobblestone_wall", item: "minecraft:snow_brick_wall"},
	"minecraft:snow_bricks":                        {twin: "minecraft:stone", item: "minecraft:snow_bricks"},
	"minecraft:stripped_poplar_log":                {twin: "minecraft:stripped_oak_log", item: "minecraft:stripped_poplar_log"},
	"minecraft:stripped_poplar_wood":               {twin: "minecraft:stripped_oak_wood", item: "minecraft:stripped_poplar_wood"},
	"minecraft:white_concrete_double_slab":         {twin: "minecraft:smooth_stone_double_slab", item: "minecraft:white_concrete_slab"},
	"minecraft:white_concrete_slab":                {twin: "minecraft:smooth_stone_slab", item: "minecraft:white_concrete_slab"},
	"minecraft:white_concrete_stairs":              {twin: "minecraft:stone_stairs", item: "minecraft:white_concrete_stairs"},
	"minecraft:white_wool_double_slab":             {twin: "minecraft:smooth_stone_double_slab", item: "minecraft:white_wool_slab"},
	"minecraft:white_wool_slab":                    {twin: "minecraft:smooth_stone_slab", item: "minecraft:white_wool_slab"},
	"minecraft:white_wool_stairs":                  {twin: "minecraft:stone_stairs", item: "minecraft:white_wool_stairs"},
	"minecraft:yellow_concrete_double_slab":        {twin: "minecraft:smooth_stone_double_slab", item: "minecraft:yellow_concrete_slab"},
	"minecraft:yellow_concrete_slab":               {twin: "minecraft:smooth_stone_slab", item: "minecraft:yellow_concrete_slab"},
	"minecraft:yellow_concrete_stairs":             {twin: "minecraft:stone_stairs", item: "minecraft:yellow_concrete_stairs"},
	"minecraft:yellow_poplar_leaves":               {twin: "minecraft:oak_leaves", item: "minecraft:yellow_poplar_leaves"},
	"minecraft:yellow_wool_double_slab":            {twin: "minecraft:smooth_stone_double_slab", item: "minecraft:yellow_wool_slab"},
	"minecraft:yellow_wool_slab":                   {twin: "minecraft:smooth_stone_slab", item: "minecraft:yellow_wool_slab"},
	"minecraft:yellow_wool_stairs":                 {twin: "minecraft:stone_stairs", item: "minecraft:yellow_wool_stairs"},
}

// v2259UnresolvedRetail are retail 1.26.70 blocks with no schema-identical
// twin; they stay reserved until a reviewed fact source exists.
var v2259UnresolvedRetail = []string{"minecraft:disc_press"}

func v2259TwinFor(name string) (v2259Twin, bool) {
	twin, ok := v2259Twins[name]
	return twin, ok
}

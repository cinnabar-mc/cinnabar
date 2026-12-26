package main

import (
	"encoding/json"
	"errors"
	"fmt"
	"sort"
	"strings"
)

func canonicalBlockName(name string) string {
	if strings.ContainsRune(name, ':') {
		return name
	}
	return "minecraft:" + name
}

type canonicalScalar struct {
	Type  string `json:"type"`
	Value any    `json:"value"`
}

func canonicalTypedState(properties []StateProperty) ([]byte, error) {
	sorted := append([]StateProperty(nil), properties...)
	sort.Slice(sorted, func(i, j int) bool { return sorted[i].Name < sorted[j].Name })
	canonical := make(map[string]canonicalScalar, len(sorted))
	for _, property := range sorted {
		if property.Name == "" {
			return nil, errors.New("state property name is empty")
		}
		if _, exists := canonical[property.Name]; exists {
			return nil, fmt.Errorf("duplicate state property %q", property.Name)
		}
		var scalar canonicalScalar
		switch property.Value.Kind {
		case ScalarByte:
			scalar = canonicalScalar{Type: "byte", Value: property.Value.Byte}
		case ScalarInt:
			scalar = canonicalScalar{Type: "int", Value: property.Value.Int}
		case ScalarString:
			scalar = canonicalScalar{Type: "string", Value: property.Value.String}
		default:
			return nil, fmt.Errorf("property %q has unknown scalar type %d", property.Name, property.Value.Kind)
		}
		canonical[property.Name] = scalar
	}
	return json.Marshal(canonical)
}

func canonicalRecordKey(name string, state []byte) string {
	return canonicalBlockName(name) + "\x00" + string(state)
}

func collisionSeedIsUnit(seed CollisionSeed) bool {
	if seed.Confidence == CollisionConfidenceNone || len(seed.Boxes) != 1 {
		return false
	}
	box := seed.Boxes[0]
	return box == (CollisionBox{MaxX: 100_000_000, MaxY: 100_000_000, MaxZ: 100_000_000})
}

func chiseledBookshelfCollisionIsExact(seed CollisionSeed) bool {
	return seed.ShapeID == 1 &&
		seed.Confidence == CollisionConfidenceCollisionOnly &&
		len(seed.Boxes) == 1 &&
		seed.Boxes[0] == (CollisionBox{MaxX: 100_000_000, MaxY: 100_000_000, MaxZ: 100_000_000})
}

func finalizeGeometryFacts(record *Record) {
	if isBeeHousingName(record.Name) {
		if beeHousingCollisionIsExact(record.CollisionSeed) {
			record.Flags = flagCubeGeometry | flagOccludesFullFace
			record.FaceCoverage = 0x3f
		} else {
			record.Flags &^= flagCubeGeometry | flagOccludesFullFace
			record.FaceCoverage = 0
		}
		return
	}
	if record.ModelFamily == ModelFamilyChiseledBookshelf {
		if chiseledBookshelfCollisionIsExact(record.CollisionSeed) {
			record.Flags = flagCubeGeometry | flagOccludesFullFace
			record.FaceCoverage = 0x3f
		} else {
			record.Flags &^= flagCubeGeometry | flagOccludesFullFace
			record.FaceCoverage = 0
		}
		return
	}
	if (record.ModelFamily == ModelFamilyStatue || record.ModelFamily == ModelFamilyCuboid) && record.CollisionSeed.Confidence != CollisionConfidenceNone && !collisionSeedIsUnit(record.CollisionSeed) {
		record.Flags &^= flagCubeGeometry | flagOccludesFullFace
		record.FaceCoverage = 0
		return
	}
	if record.Flags&flagLeafModel != 0 {
		record.ModelFamily = ModelFamilyLeaves
	} else if record.Flags&flagCubeGeometry != 0 && record.ModelFamily == ModelFamilyUnknown {
		record.ModelFamily = ModelFamilyCube
	}
	if record.Flags&flagOccludesFullFace != 0 || (record.ModelFamily == ModelFamilyCube && collisionSeedIsUnit(record.CollisionSeed)) {
		record.FaceCoverage = 0x3f
	}
}

func typedProperties(properties map[string]any) ([]StateProperty, error) {
	result := make([]StateProperty, 0, len(properties))
	for name, raw := range properties {
		var scalar TypedScalar
		switch value := raw.(type) {
		case bool:
			scalar.Kind = ScalarByte
			if value {
				scalar.Byte = 1
			}
		case uint8:
			scalar = TypedScalar{Kind: ScalarByte, Byte: value}
		case int8:
			scalar = TypedScalar{Kind: ScalarByte, Byte: byte(value)}
		case int32:
			scalar = TypedScalar{Kind: ScalarInt, Int: value}
		case string:
			scalar = TypedScalar{Kind: ScalarString, String: value}
		default:
			return nil, fmt.Errorf("property %s has unsupported scalar type %T", name, raw)
		}
		result = append(result, StateProperty{Name: name, Value: scalar})
	}
	return result, nil
}

func beeHousingCollisionIsExact(seed CollisionSeed) bool {
	return seed.ShapeID == 1 &&
		seed.Confidence == CollisionConfidenceCollisionOnly &&
		len(seed.Boxes) == 1 &&
		seed.Boxes[0] == (CollisionBox{MaxX: 100_000_000, MaxY: 100_000_000, MaxZ: 100_000_000})
}

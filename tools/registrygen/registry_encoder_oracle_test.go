package main

import (
	"bytes"
	"errors"
	"fmt"
	"sort"
)

func defaultMetadata(records []Record) RegistryMetadata {
	names := make(map[string]struct{}, len(records))
	for _, record := range records {
		names[record.Name] = struct{}{}
	}
	return RegistryMetadata{
		Protocol:           registryProtocol,
		CanonicalNames:     uint32(len(names)),
		CanonicalStates:    uint32(len(records)),
		ValentineGapNames:  uint32(len(names)),
		ValentineGapStates: uint32(len(records)),
	}
}

func encode(records []Record) ([]byte, error) {
	compat := append([]Record(nil), records...)
	for i := range compat {
		if compat[i].Provenance == 0 {
			compat[i].Provenance = ProvenanceDragonfly
		}
	}
	return encodeWithMetadata(defaultMetadata(compat), compat)
}

func encodeWithMetadata(metadata RegistryMetadata, records []Record) ([]byte, error) {
	if len(records) > maxRecordCount {
		return nil, fmt.Errorf("too many records: %d exceeds %d", len(records), maxRecordCount)
	}
	if metadata.Protocol != registryProtocol && metadata.Protocol != v2259BlockProtocol {
		return nil, fmt.Errorf("registry protocol %d is unsupported", metadata.Protocol)
	}
	if metadata.CanonicalStates != uint32(len(records)) {
		return nil, fmt.Errorf("metadata canonical state count %d does not match %d records", metadata.CanonicalStates, len(records))
	}
	if metadata.ValentineStates+metadata.ValentineGapStates != metadata.CanonicalStates {
		return nil, fmt.Errorf("Valentine state span %d+%d does not match canonical %d", metadata.ValentineStates, metadata.ValentineGapStates, metadata.CanonicalStates)
	}
	if metadata.ValentineNames+metadata.ValentineGapNames != metadata.CanonicalNames {
		return nil, fmt.Errorf("Valentine name span %d+%d does not match canonical %d", metadata.ValentineNames, metadata.ValentineGapNames, metadata.CanonicalNames)
	}

	sorted := append([]Record(nil), records...)
	sort.Slice(sorted, func(i, j int) bool {
		return sorted[i].SequentialID < sorted[j].SequentialID
	})

	seenSequentialIDs := make(map[uint32]struct{}, len(sorted))
	seenNetworkHashes := make(map[uint32]struct{}, len(sorted))
	canonicalNames := make(map[string]struct{}, len(sorted))
	valentineNames := make(map[string]struct{}, len(sorted))
	valentineStates := 0
	for _, record := range sorted {
		if !validRecordFlags(record.Flags) {
			return nil, fmt.Errorf("invalid flags %#x for sequential ID %d", record.Flags, record.SequentialID)
		}
		if _, exists := seenSequentialIDs[record.SequentialID]; exists {
			return nil, fmt.Errorf("duplicate sequential ID: %d", record.SequentialID)
		}
		seenSequentialIDs[record.SequentialID] = struct{}{}
		if _, exists := seenNetworkHashes[record.NetworkHash]; exists {
			return nil, fmt.Errorf("duplicate network hash: %#x", record.NetworkHash)
		}
		seenNetworkHashes[record.NetworkHash] = struct{}{}
		if len(record.Name) > maxNameBytes {
			return nil, fmt.Errorf("name too long for sequential ID %d: %d bytes", record.SequentialID, len(record.Name))
		}
		if len(record.StateJSON) > maxStateBytes {
			return nil, fmt.Errorf("state payload too large for sequential ID %d: %d bytes", record.SequentialID, len(record.StateJSON))
		}
		if record.BeaconTint > maxBeaconTint || (metadata.Protocol == registryProtocol && record.BeaconTint != BeaconTintUnresolved) {
			return nil, fmt.Errorf("invalid beacon tint %d for protocol %d", record.BeaconTint, metadata.Protocol)
		}
		if record.Traits & ^uint64(allBlockTraits) != 0 || record.Survival > maxSurvivalRule {
			return nil, fmt.Errorf("invalid compiled traits for sequential ID %d", record.SequentialID)
		}
		if record.ModelFamily > maxModelFamily {
			return nil, fmt.Errorf("invalid model family %d for sequential ID %d", record.ModelFamily, record.SequentialID)
		}
		if record.ContributorRole > maxContributorRole {
			return nil, fmt.Errorf("invalid contributor role %d for sequential ID %d", record.ContributorRole, record.SequentialID)
		}
		if record.ModelState.Mask&^uint8((1<<maxModelStateField)-1) != 0 {
			return nil, fmt.Errorf("invalid model-state mask %#x for sequential ID %d", record.ModelState.Mask, record.SequentialID)
		}
		for field, value := range record.ModelState.Values {
			present := record.ModelState.Mask&(1<<field) != 0
			if !present && value != 0 {
				return nil, fmt.Errorf("absent model-state field %d is non-zero for sequential ID %d", field+1, record.SequentialID)
			}
		}
		if record.FaceCoverage&^uint8(0x3f) != 0 {
			return nil, fmt.Errorf("invalid face coverage %#x for sequential ID %d", record.FaceCoverage, record.SequentialID)
		}
		if record.CollisionSeed.Confidence > maxCollisionConfidence {
			return nil, fmt.Errorf("invalid collision confidence %d for sequential ID %d", record.CollisionSeed.Confidence, record.SequentialID)
		}
		if len(record.CollisionSeed.Boxes) > maxCollisionBoxesPerRecord {
			return nil, fmt.Errorf("collision boxes %d exceed %d for sequential ID %d", len(record.CollisionSeed.Boxes), maxCollisionBoxesPerRecord, record.SequentialID)
		}
		if record.CollisionSeed.Confidence == CollisionConfidenceNone && len(record.CollisionSeed.Boxes) != 0 {
			return nil, fmt.Errorf("collision boxes without confidence for sequential ID %d", record.SequentialID)
		}
		for boxIndex, box := range record.CollisionSeed.Boxes {
			if err := validateCollisionBox(box); err != nil {
				return nil, fmt.Errorf("collision box %d for sequential ID %d: %w", boxIndex, record.SequentialID, err)
			}
		}
		if record.Provenance&^allProvenance != 0 || record.Provenance == 0 {
			return nil, fmt.Errorf("invalid provenance %#x for sequential ID %d", record.Provenance, record.SequentialID)
		}
		canonicalNames[record.Name] = struct{}{}
		if record.Provenance&ProvenanceValentine != 0 {
			valentineStates++
			valentineNames[record.Name] = struct{}{}
		}
	}
	if len(canonicalNames) != int(metadata.CanonicalNames) {
		return nil, fmt.Errorf("canonical provenance name count %d does not match metadata %d", len(canonicalNames), metadata.CanonicalNames)
	}
	if valentineStates != int(metadata.ValentineStates) {
		return nil, fmt.Errorf("Valentine provenance state count %d does not match metadata %d", valentineStates, metadata.ValentineStates)
	}
	if len(valentineNames) != int(metadata.ValentineNames) {
		return nil, fmt.Errorf("Valentine provenance name count %d does not match metadata %d", len(valentineNames), metadata.ValentineNames)
	}

	encoded := appendRegistryMetadata(nil, metadata)
	for _, record := range sorted {
		encoded = appendRecordHeader(encoded, record, metadata.Protocol == registryProtocol)
		for _, box := range record.CollisionSeed.Boxes {
			encoded = appendCollisionBox(encoded, box)
		}
		encoded = append(encoded, record.Name...)
		encoded = append(encoded, record.StateJSON...)
	}
	return encoded, nil
}

func validateCollisionBox(box CollisionBox) error {
	if box.MinX > box.MaxX || box.MinY > box.MaxY || box.MinZ > box.MaxZ {
		return errors.New("collision bounds are inverted")
	}
	if box.MinX < collisionLocalHaloMin || box.MinY < collisionLocalHaloMin || box.MinZ < collisionLocalHaloMin ||
		box.MaxX > collisionLocalHaloMax || box.MaxY > collisionLocalHaloMax || box.MaxZ > collisionLocalHaloMax {
		return errors.New("collision bounds exceed the one-block query halo")
	}
	return nil
}

func validRecordFlags(flags uint8) bool {
	if flags&^allBlockFlags != 0 {
		return false
	}
	air := flags&flagAir != 0
	cube := flags&flagCubeGeometry != 0
	occludes := flags&flagOccludesFullFace != 0
	leaf := flags&flagLeafModel != 0
	return (!air || flags == flagAir) && (!occludes || cube) && (!leaf || (cube && !occludes))
}

func recordsEqual(a, b Record) bool {
	return a.SequentialID == b.SequentialID && a.NetworkHash == b.NetworkHash && a.Flags == b.Flags &&
		a.Name == b.Name && bytes.Equal(a.StateJSON, b.StateJSON) && a.ModelFamily == b.ModelFamily &&
		a.ContributorRole == b.ContributorRole && a.ModelState == b.ModelState && a.FaceCoverage == b.FaceCoverage &&
		a.CollisionSeed.ShapeID == b.CollisionSeed.ShapeID && a.CollisionSeed.Confidence == b.CollisionSeed.Confidence &&
		collisionBoxesEqual(a.CollisionSeed.Boxes, b.CollisionSeed.Boxes) && a.Provenance == b.Provenance
}

func collisionBoxesEqual(a, b []CollisionBox) bool {
	if len(a) != len(b) {
		return false
	}
	for index := range a {
		if a[index] != b[index] {
			return false
		}
	}
	return true
}

func metadataForRecords(records []Record) RegistryMetadata {
	allNames := make(map[string]struct{}, len(records))
	valentineNames := make(map[string]struct{}, len(records))
	gapNames := make(map[string]struct{}, len(records))
	metadata := RegistryMetadata{Protocol: registryProtocol, CanonicalStates: uint32(len(records))}
	for _, record := range records {
		allNames[record.Name] = struct{}{}
		if record.Provenance&ProvenanceValentine != 0 {
			metadata.ValentineStates++
			valentineNames[record.Name] = struct{}{}
		} else {
			metadata.ValentineGapStates++
			gapNames[record.Name] = struct{}{}
		}
	}
	metadata.CanonicalNames = uint32(len(allNames))
	metadata.ValentineNames = uint32(len(valentineNames))
	metadata.ValentineGapNames = uint32(len(gapNames))
	return metadata
}

package main

import (
	"bytes"
	"crypto/sha256"
	"encoding/binary"
	"errors"
	"fmt"
)

const lightRegistryHeader = "LREG1001"

// applyRetailLightCorrections applies identified native corrections to properties (emission | filter<<4,
// parallel to records) and returns the number of changed states.
func applyRetailLightCorrections(records []Record, properties []byte) (int, error) {
	if len(records) != len(properties) {
		return 0, errors.New("light property count does not match records")
	}
	changed := 0
	for index, record := range records {
		if record.Name == retailReservedName {
			continue
		}
		current := properties[index]
		// Every portal axis emits eleven and transmits light, including the
		// unknown-axis state absent from Dragonfly's block implementation.
		if record.Name == "minecraft:portal" {
			const nativePortalLight byte = 11
			if current != nativePortalLight {
				properties[index] = nativePortalLight
				changed++
			}
			continue
		}
		// Snow layers transmit light regardless of their height. Ice uses
		// dampening three; packed and blue ice retain their separate rules.
		isSnowLayer := record.Name == "minecraft:snow_layer"
		isTransparentIce := record.Name == "minecraft:ice" || record.Name == "minecraft:frosted_ice"
		isStillWater := record.Name == "minecraft:water"
		isFlowingWater := record.Name == "minecraft:flowing_water"
		if isSnowLayer || isTransparentIce || isStillWater || isFlowingWater {
			var filter byte
			switch {
			case isTransparentIce:
				filter = 3
			case isStillWater:
				// Final registration uses one for a
				// current BaseGameVersion (>= native gate 1.21.130).
				// Older level compatibility retains two; this projection
				// targets the current registry-foundation game version.
				filter = 1
			case isFlowingWater:
				// Vanilla flowing liquid has no version gate here:
				// still and flowing types differ.
				filter = 2
			}
			next := current&0x0f | filter<<4
			if next != current {
				properties[index] = next
				changed++
			}
			continue
		}
		emission, stateResolved, err := stateEmission(record)
		if err != nil {
			return 0, err
		}
		if stateResolved {
			next := current&0xf0 | emission
			if next != current {
				properties[index] = next
				changed++
			}
		}
	}
	return changed, nil
}

func decodeLREGProperties(data, breg []byte, expectedProtocol uint32, expectedCount int) ([]byte, error) {
	if expectedCount > maxRecordCount || len(data) != 48+expectedCount+sha256.Size || string(data[:8]) != lightRegistryHeader || binary.LittleEndian.Uint32(data[8:12]) != expectedProtocol || int(binary.LittleEndian.Uint32(data[12:16])) != expectedCount {
		return nil, fmt.Errorf("input is not protocol-%d LREG1001 with %d records", expectedProtocol, expectedCount)
	}
	bregDigest := sha256.Sum256(breg)
	if !bytes.Equal(data[16:48], bregDigest[:]) {
		return nil, errors.New("LREG BREG binding mismatch")
	}
	payloadEnd := 48 + expectedCount
	payloadDigest := sha256.Sum256(data[:payloadEnd])
	if !bytes.Equal(data[payloadEnd:], payloadDigest[:]) {
		return nil, errors.New("LREG payload digest mismatch")
	}
	return append([]byte(nil), data[48:payloadEnd]...), nil
}

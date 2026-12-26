package main

import (
	"fmt"
)

const (
	retailReservedName  = "cinnabar:reserved"
	retailReservedCount = 383
)

type sequentialIDRange struct {
	first uint32
	last  uint32
}

var retailReservedRanges = [...]sequentialIDRange{
	{1, 1}, {382, 382}, {1258, 1258}, {1266, 1266}, {1273, 1273}, {1528, 1528},
	{2712, 2712}, {3339, 3340}, {3778, 3778}, {3784, 3784}, {4152, 4157},
	{5373, 5388}, {5526, 5529}, {6105, 6105}, {6316, 6316}, {6416, 6416},
	{6770, 6775}, {6847, 6847}, {6858, 6859}, {7295, 7295}, {7300, 7303},
	{7306, 7306}, {7332, 7332}, {7362, 7365}, {7989, 7989}, {8713, 8874},
	{9257, 9257}, {10018, 10036}, {10394, 10394}, {11699, 11699}, {12519, 12519},
	{12726, 12726}, {12827, 12827}, {12891, 12891}, {12944, 12944}, {12953, 12958},
	{13526, 13526}, {13819, 13819}, {13839, 13839}, {13967, 13967}, {14573, 14573},
	{14586, 14586}, {14637, 14646}, {14648, 14648}, {15027, 15027}, {15115, 15115},
	{15231, 15320}, {15374, 15379}, {15867, 15867}, {16121, 16124}, {16834, 16839},
	{16842, 16842},
}

func isRetailReservedSequentialID(id uint32) bool {
	for _, span := range retailReservedRanges {
		if id < span.first {
			return false
		}
		if id <= span.last {
			return true
		}
	}
	return false
}

func reservedStateJSON(id uint32) []byte {
	return []byte(fmt.Sprintf(`{"reserved_id":{"type":"int","value":%d}}`, id))
}

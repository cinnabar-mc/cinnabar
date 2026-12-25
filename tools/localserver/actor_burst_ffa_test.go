package main

import (
	"encoding/json"
	"math"
	"os"
	"testing"

	"github.com/go-gl/mathgl/mgl32"
	"github.com/sandertv/gophertunnel/minecraft/protocol/packet"
)

// actorBurstFFAReach bounds a benchmark crowd, including its strafing; the runner relies on it.
const actorBurstFFAReach = 16

// ffaScene is the part of the benchmark runner's staging data that needs suitable terrain.
type ffaScene struct {
	Players int        `json:"players"`
	Center  mgl32.Vec3 `json:"center"`
	Park    mgl32.Vec3 `json:"park"`
	Route   struct {
		Start mgl32.Vec3 `json:"start"`
		End   mgl32.Vec3 `json:"end"`
	} `json:"route"`
}

func loadFFAScene(t *testing.T) ffaScene {
	t.Helper()
	data, err := os.ReadFile("../cinnabar-mcp/src/benchmark/ffa_crowd.json")
	if err != nil {
		t.Fatal(err)
	}
	var scene ffaScene
	if err := json.Unmarshal(data, &scene); err != nil {
		t.Fatal(err)
	}
	return scene
}

// The crowd and camera need open water, and the parked player dry, level ground.
func TestBenchmarkFFASceneFitsTheTerrainFixture(t *testing.T) {
	scene := loadFFAScene(t)
	if scene.Center[1] != terrainSea+1 {
		t.Fatalf("crowd stands at %v, not on the water", scene.Center[1])
	}
	x, z := int(scene.Center[0]), int(scene.Center[2])
	nearest := min(z-actorBurstFFAReach, int(scene.Route.Start[2]), int(scene.Route.End[2]))
	for dx := -actorBurstFFAReach; dx <= actorBurstFFAReach; dx++ {
		for at := nearest; at <= z+actorBurstFFAReach; at++ {
			if height := terrainHeight(x+dx, at); height > terrainSea {
				t.Fatalf("land %d blocks high at %d, %d", height, x+dx, at)
			}
		}
	}
	px, pz := int(math.Floor(float64(scene.Park[0]))), int(math.Floor(float64(scene.Park[2])))
	for dx := -1; dx <= 1; dx++ {
		for dz := -1; dz <= 1; dz++ {
			if height := terrainHeight(px+dx, pz+dz); height <= terrainSea || float32(height+1) != scene.Park[1] {
				t.Fatalf("ground at %d, %d is %d high", px+dx, pz+dz, height)
			}
		}
	}
}

func TestActorBurstFFAFightsAroundItsCenterWithAChangingHUD(t *testing.T) {
	scene := loadFFAScene(t)
	origin := scene.Center.Add(mgl32.Vec3{0, actorBurstEyeHeight, 0})
	swings := make(map[uint64]int)
	bars, kills, scores := make(map[string]bool), 0, 0
	for tick := range actorBurstSwingPeriod {
		for _, fixture := range actorBurstSwingTick(actorBurstFFA, scene.Players, tick, origin) {
			switch pk := fixture.(type) {
			case *packet.MoveActorAbsolute:
				offset := pk.Position.Sub(origin)
				if distance := offset.Len(); math.Abs(float64(offset[1])) > 1e-3 || distance < 0.4 || distance > actorBurstFFAReach {
					t.Fatalf("fighter %d strayed to %v", pk.EntityRuntimeID, offset)
				}
			case *packet.Animate:
				swings[pk.EntityRuntimeID]++
			case *packet.SetTitle:
				bars[pk.Text] = true
			case *packet.Text:
				kills++
			case *packet.SetScore:
				scores++
			}
		}
	}
	if len(swings) != scene.Players || swings[actorBurstFirstID] != actorBurstSwingPeriod/2 {
		t.Fatalf("%d fighters swung, the first %d times", len(swings), swings[actorBurstFirstID])
	}
	if len(bars) != 2 || scores != 2 || kills != 1 {
		t.Fatalf("a period changed %d action bars, %d scores and %d kills", len(bars), scores, kills)
	}
}

func TestActorBurstFFASpawnsAtTheRequestedPlaceAndClearsItsSidebar(t *testing.T) {
	ordinary := &packet.CommandRequest{CommandLine: "/give stone"}
	inner := &cameraFixtureConn{read: []packet.Packet{
		&packet.CommandRequest{CommandLine: "/actorburst 2 ffa at -100 63 40.5"},
		&packet.CommandRequest{CommandLine: "/actorburst clear"},
		ordinary,
	}}
	if got, err := (&actorBurstConn{Conn: inner}).ReadPacket(); err != nil || got != ordinary {
		t.Fatal("ordinary command was swallowed")
	}
	first, ok := inner.written[1].(*packet.AddPlayer)
	if !ok || !first.Position.ApproxEqualThreshold(mgl32.Vec3{-98, 63, 40.5}, 1e-3) {
		t.Fatal("crowd ignored the requested position")
	}
	shown, removed := false, false
	for _, fixture := range inner.written {
		switch fixture.(type) {
		case *packet.SetDisplayObjective:
			shown = true
		case *packet.RemoveObjective:
			removed = shown
		}
	}
	if !removed {
		t.Fatal("the sidebar was not shown and then removed")
	}
	for _, command := range []string{"/actorburst 2 ffa at 1 2", "/actorburst 2 ffa at 1 2 NaN", "/actorburst 2 ffa at 1 2 3 4"} {
		line, _ := actorBurstAt(command, mgl32.Vec3{})
		if _, _, ok := actorBurstCommand(line); ok {
			t.Fatalf("accepted %q", command)
		}
	}
}

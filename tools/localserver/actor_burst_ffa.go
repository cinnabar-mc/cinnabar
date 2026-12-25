package main

import (
	"fmt"
	"math"
	"strconv"
	"strings"

	"github.com/go-gl/mathgl/mgl32"
	"github.com/sandertv/gophertunnel/minecraft/protocol"
	"github.com/sandertv/gophertunnel/minecraft/protocol/packet"
)

// actorBurstFFA is the mode of a crowded free-for-all fight with an active HUD.
const actorBurstFFA = "ffa"

const actorBurstFFAObjective = "cinnabar_actor_burst"

// Input ticks between the fight's HUD changes: the action bar with the sidebar, and the kill feed.
const (
	actorBurstFFAStatusTicks = 20
	actorBurstFFAKillTicks   = 40
)

// actorBurstAt splits a trailing " at X Y Z" feet position off a command, so a crowd's place need
// not depend on where the player has settled. It returns the eye position there. Commands without
// a valid suffix come back whole, with origin.
func actorBurstAt(command string, origin mgl32.Vec3) (string, mgl32.Vec3) {
	burst, at, ok := strings.Cut(command, " at ")
	fields := strings.Fields(at)
	if !ok || len(fields) != 3 {
		return command, origin
	}
	var feet mgl32.Vec3
	for axis, field := range fields {
		value, err := strconv.ParseFloat(field, 32)
		if err != nil || math.IsNaN(value) || math.IsInf(value, 0) {
			return command, origin
		}
		feet[axis] = float32(value)
	}
	return burst, feet.Add(mgl32.Vec3{0, actorBurstEyeHeight, 0})
}

// actorBurstFFAPosition spreads fighters' feet evenly over a disc around the eye origin, on a
// sunflower spiral that leaves its middle free.
func actorBurstFFAPosition(index int, origin mgl32.Vec3) mgl32.Vec3 {
	const middle, spacing = 2, 1.5
	goldenAngle := math.Pi * (3 - math.Sqrt(5))
	sin, cos := math.Sincos(float64(index) * goldenAngle)
	radius := middle + spacing*math.Sqrt(float64(index))
	return origin.Add(mgl32.Vec3{float32(radius * cos), -actorBurstEyeHeight, float32(radius * sin)})
}

// actorBurstFFATick strafes every fighter and swings half of them, each out of step with its
// neighbours, and changes the HUD on its schedule.
func actorBurstFFATick(count, tick int, origin mgl32.Vec3) []packet.Packet {
	const stagger = 7
	var packets []packet.Packet
	for index := range count {
		own := tick + index*stagger
		packets = append(packets, actorBurstStrafe(index, own, actorBurstFFAPosition(index, origin), origin))
		if own%2 == 0 {
			packets = append(packets, actorBurstSwing(index))
		}
	}
	if tick%actorBurstFFAStatusTicks == 0 {
		second := tick / actorBurstFFAStatusTicks
		packets = append(packets,
			&packet.SetTitle{ActionType: packet.TitleActionSetActionBar, Text: fmt.Sprintf("Combat: %ds", 15-second%15)},
			actorBurstFFAScores(count, second),
		)
	}
	if tick%actorBurstFFAKillTicks == 0 {
		kill := tick / actorBurstFFAKillTicks
		packets = append(packets, &packet.Text{
			TextType: packet.TextTypeRaw,
			Message:  fmt.Sprintf("Fixture %03d was slain by Fixture %03d", kill%count+1, (kill+1)%count+1),
		})
	}
	return packets
}

// actorBurstFFASidebar shows the fight's scoreboard.
func actorBurstFFASidebar(count int) []packet.Packet {
	return []packet.Packet{
		&packet.SetDisplayObjective{
			DisplaySlot: packet.ScoreboardSlotSidebar, ObjectiveName: actorBurstFFAObjective,
			DisplayName: "Fixture FFA", CriteriaName: "dummy", SortOrder: packet.ScoreboardSortOrderDescending,
		},
		actorBurstFFAScores(count, 0),
	}
}

// actorBurstFFAScores sets every sidebar line; the kill count follows the fight's seconds.
func actorBurstFFAScores(count, second int) packet.Packet {
	scores := &packet.SetScore{}
	for index, line := range []struct {
		name  string
		score int
	}{{"Players", count}, {"Kills", second}, {"Deaths", 0}} {
		scores.Entries = append(scores.Entries, protocol.ScoreboardEntry{
			EntryID: int64(index + 1), ObjectiveName: actorBurstFFAObjective, Score: int32(line.score),
			IdentityType: protocol.ScoreboardIdentityFakePlayer, DisplayName: line.name,
		})
	}
	return scores
}

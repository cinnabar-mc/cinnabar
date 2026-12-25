package experience

import (
	"math"
	"testing"
	"time"

	"github.com/df-mc/dragonfly/server/player"
	"github.com/df-mc/dragonfly/server/world"
	"github.com/go-gl/mathgl/mgl64"
)

const (
	// probeVelocity sets its actor's velocity to (0.25, 0.5, -0.25).
	probeVelocity = 41
	// probeKnockBack knocks its actor back from the probe's centre, 0.4 out and 0.375 up.
	probeKnockBack = 42
)

const motionActor = "3f2a7c1e-8b4d-4e6a-9c5f-1d2e3f4a5b6c"

// beyondFloat32 is finite as a float64 but infinite as the float32 a motion packet carries.
const beyondFloat32 = 1e39

// A result moves only its actor, once, and by values that stay finite as 32-bit floats.
func TestMotionOfMovesOnlyTheActorOnce(t *testing.T) {
	velocity := func(player string, v Position) Op {
		return Op{SetVelocity: &SetVelocityOp{Player: player, Velocity: v}}
	}
	knockBack := func(force, height float64) Op {
		return Op{KnockBack: &KnockBackOp{Player: motionActor, Force: force, Height: height}}
	}
	for _, op := range []Op{velocity(motionActor, Position{0, 1, 0}), knockBack(0.4, 0.4)} {
		if _, err := motionOf(op, motionActor, nil); err != nil {
			t.Errorf("motionOf(%+v) = %v, want a motion", op, err)
		}
	}
	staged, _ := motionOf(knockBack(0.4, 0.4), motionActor, nil)
	for name, tc := range map[string]struct {
		op      Op
		actorID string
		staged  *actorMotion
	}{
		"another player":            {velocity("00000000-0000-4000-8000-000000000001", Position{}), motionActor, nil},
		"no actor":                  {velocity(motionActor, Position{}), "", nil},
		"second motion":             {velocity(motionActor, Position{}), motionActor, staged},
		"NaN velocity":              {velocity(motionActor, Position{X: math.NaN()}), motionActor, nil},
		"infinite force":            {knockBack(math.Inf(1), 0.4), motionActor, nil},
		"infinite height":           {knockBack(0.4, math.Inf(-1)), motionActor, nil},
		"NaN source":                {Op{KnockBack: &KnockBackOp{Player: motionActor, Source: Position{Z: math.NaN()}}}, motionActor, nil},
		"velocity x beyond float32": {velocity(motionActor, Position{X: beyondFloat32}), motionActor, nil},
		"velocity y beyond float32": {velocity(motionActor, Position{Y: -beyondFloat32}), motionActor, nil},
		"velocity z beyond float32": {velocity(motionActor, Position{Z: beyondFloat32}), motionActor, nil},
		"source beyond float32":     {Op{KnockBack: &KnockBackOp{Player: motionActor, Source: Position{X: beyondFloat32}}}, motionActor, nil},
		"force beyond float32":      {knockBack(beyondFloat32, 0.4), motionActor, nil},
		"height beyond float32":     {knockBack(0.4, beyondFloat32), motionActor, nil},
	} {
		if _, err := motionOf(tc.op, tc.actorID, tc.staged); err == nil {
			t.Errorf("%s: motionOf accepted %+v", name, tc.op)
		}
	}
}

// actorVelocityAfter waits for the tells to reach want, then reads the actor's velocity.
func (f *hostFixture) actorVelocityAfter(want string) mgl64.Vec3 {
	f.t.Helper()
	f.waitTells(5*time.Second, want)
	var v mgl64.Vec3
	f.do(func(tx *world.Tx) { v = f.player(tx).Velocity() })
	return v
}

// A committed velocity becomes the actor's own.
func TestCallbackSetsTheActorsVelocity(t *testing.T) {
	log, _ := testLog(t)
	sup, _ := startProbe(t, log)
	f := newHostFixture(t, log, map[string]*Supervisor{"probe": sup})
	at := probePos(probeVelocity)
	f.place(probeCounter, at, nil)
	f.moveTo(beside(at))
	f.activate(at)
	if got, want := f.actorVelocityAfter("velocity ok"), (mgl64.Vec3{0.25, 0.5, -0.25}); !got.ApproxEqual(want) {
		t.Errorf("velocity = %v, want %v", got, want)
	}
}

// A committed knockback pushes the actor away from its source, as an attack's knockback does:
// the actor stands east of the probe, so it is pushed east and up.
func TestCallbackKnocksTheActorBack(t *testing.T) {
	log, _ := testLog(t)
	sup, _ := startProbe(t, log)
	f := newHostFixture(t, log, map[string]*Supervisor{"probe": sup})
	at := probePos(probeKnockBack)
	f.place(probeCounter, at, nil)
	f.moveTo(beside(at))
	f.activate(at)
	if got, want := f.actorVelocityAfter("knock back ok"), (mgl64.Vec3{0.4, 0.375, 0}); !got.ApproxEqual(want) {
		t.Errorf("velocity = %v, want %v", got, want)
	}
}

func TestCallbackKnockBackFollowsVehicleMoveAndDismount(t *testing.T) {
	f := newEntityFixture(t)
	handle := f.spawnEntity()
	f.do(f.source, func(tx *world.Tx) {
		actor, _ := f.actor.Entity(tx)
		vehicle, ok := f.h.findEntity(tx, "probe", handle)
		if !ok || !tx.Mount(actor, vehicle, 0) {
			t.Fatal("vehicle mount failed")
		}
	})
	f.d.seq++
	ev, snap := f.request()
	state := snap.req.Info.Context.Entities[0].State
	state.Position.X = 2
	f.do(ev.w, func(tx *world.Tx) {
		ops := []Op{
			{Entity: &EntityCommand{Action: EntityOp{Type: "update", State: &state, Teleport: true}}},
			{Entity: &EntityCommand{Action: EntityOp{Type: "dismount"}}},
			{KnockBack: &KnockBackOp{Player: f.actor.UUID().String(), Source: Position{X: 1, Y: 70}, Force: 0.4, Height: 0.375}},
		}
		if _, err := f.h.apply(tx, "probe", ev, snap, ops); err != nil {
			t.Fatal(err)
		}
		actor, _ := f.actor.Entity(tx)
		p := actor.(*player.Player)
		if _, _, riding := world.Riding(p); riding {
			t.Error("actor is still mounted")
		}
		if got := p.Position().X(); got != state.Position.X {
			t.Errorf("actor x = %v, want %v", got, state.Position.X)
		}
		if got, want := p.Velocity(), (mgl64.Vec3{0.4, 0.375, 0}); !got.ApproxEqual(want) {
			t.Errorf("velocity = %v, want knockback away from the source at the new position: %v", got, want)
		}
	})
}

package experience

import (
	"context"
	"encoding/hex"
	"errors"
	"fmt"
	"strings"
	"time"
	"unicode"

	"github.com/df-mc/dragonfly/server/block/cube"
	"github.com/df-mc/dragonfly/server/entity"
	"github.com/df-mc/dragonfly/server/item"
	"github.com/df-mc/dragonfly/server/player"
	"github.com/df-mc/dragonfly/server/world"
)

// formattingPrefix starts a Minecraft formatting code, which a tell may not hold.
const formattingPrefix = '§'

// errStale discards a result whose snapshot no longer matches the world, or whose actor has left
// it. It is an expected race, not a fault.
var errStale = errors.New("stale result")

// errInvalid discards a result holding an op that the runtime should never have committed. It is
// a bug in the runtime or the adapter, so the Experience is not blamed.
var errInvalid = errors.New("invalid result")

// teller sends a tell to a player.
type teller interface {
	tell(p world.Entity, text string)
}

// messageTeller tells a player with a chat message.
type messageTeller struct{}

func (messageTeller) tell(p world.Entity, text string) {
	if pl, ok := p.(*player.Player); ok {
		pl.Message(text)
	}
}

// commit applies ops, the committed result of ev's callback on snap, in a fresh task of the
// event's world, unless the snapshot went stale or an op is invalid; then it applies nothing.
// Once the result has applied, its client messages go out to the actor's client part.
// Cancellation returns an error only when the transaction did not run.
func (h *Host) commit(ctx context.Context, d *dispatcher, ev event, snap snapshot, ops []Op) error {
	// Historical removals retain the same private-state authority as final leaves.
	if context := snap.req.Info.Context; context != nil && context.OpeningClosed {
		return h.commitLeave(d.id, ev, snap, ops)
	}
	if ev.call.Player != nil && ev.call.Player.Event.Type == "leave" {
		err := h.commitLeave(d.id, ev, snap, ops)
		if err != nil {
			h.log.Warn("leave commit refused", "experience", d.id, "error", err)
		}
		return err
	}
	for _, op := range ops {
		if op.World != nil {
			err := h.commitLifecycle(ctx, d, ev, snap, ops)
			if err != nil {
				h.log.Warn("world operation refused", "experience", d.id, "error", err)
			}
			return err
		}
	}
	var sends []*SendClientOp
	var result error
	applied := false
	task := ev.w.Do(func(tx *world.Tx) {
		sends, result = h.apply(tx, d.id, ev, snap, ops)
		applied = true
	})
	if err := await(ctx, task); err != nil && !applied {
		if ctx.Err() == nil {
			h.log.Warn("commit failed", "experience", d.id, "error", err)
		}
		return err
	}
	switch {
	case errors.Is(result, errStale):
		h.log.Info("stale result discarded", "experience", d.id, "reason", result)
	case result != nil:
		h.log.Error("invalid result discarded", "experience", d.id, "error", result)
	default:
		for _, send := range sends {
			h.sendCurrent(d, ev, send)
		}
	}
	// A completed transaction must not replay merely because its caller was cancelled.
	return nil
}

// apply checks snap against the world in tx and validates every op before it applies any. Then
// it applies the block and state ops in their order, the data writes, the slots and drops, the
// entity ops, damage, motion, and last the tells, and returns the client messages for commit to
// send. A position's data write follows its last block op, as validate checks, so applying the
// data writes after every block op changes nothing; a state op keeps the block's data and
// generation. Writes that shrink data go before those that grow it, so the Experience's total
// only falls and then rises to the net that validate checked, and no single write exceeds the
// quota.
func (h *Host) apply(tx *world.Tx, exp string, ev event, snap snapshot, ops []Op) ([]*SendClientOp, error) {
	actor, err := h.current(tx, exp, ev, snap)
	if err != nil {
		return nil, err
	}
	plan, err := h.validate(exp, ev, snap, ops)
	if err != nil {
		return nil, err
	}
	if err := slotsCurrent(actor, snap, plan.slots); err != nil {
		return nil, err
	}
	if err := containersCurrent(tx, snap, plan.containers); err != nil {
		return nil, err
	}
	if err := h.validateEntities(tx, exp, ev, snap, actor, ops); err != nil {
		return nil, err
	}
	h.simulation.mu.Lock()
	defer h.simulation.mu.Unlock()
	timers, err := h.validateTimers(exp, ev, snap, ops)
	if err != nil {
		return nil, err
	}
	for i, op := range ops {
		if op.SetBlockState != nil {
			pos := op.SetBlockState.Pos.cube()
			b, overlays, _ := ownBlock(tx.Block(pos))
			// validate checked the block and its states.
			if changed, _ := b.withStates(op.SetBlockState.States); changed != b {
				tx.SetBlock(pos, changed.inWorld(overlays), nil)
			}
			continue
		}
		if op.SetOverlays != nil {
			pos := op.SetOverlays.Pos.cube()
			b, _, _ := ownBlock(tx.Block(pos))
			// validate checked the host and its overlays; they change nothing else.
			tx.SetBlock(pos, b.inWorld(plan.overlays[i]), &world.SetOpts{
				DisableBlockUpdates: true, DisableLiquidDisplacement: true,
			})
			continue
		}
		if op.SetBlock == nil {
			continue
		}
		pos := op.SetBlock.Pos.cube()
		if op.SetBlock.ID == airID {
			tx.SetBlock(pos, nil, nil)
			h.store.Remove(exp, ev.instance.storeKey(pos))
			continue
		}
		b, _ := h.reg.Lookup(op.SetBlock.ID)
		tx.SetBlock(pos, b.inWorld(nil), nil)
		h.store.Place(exp, ev.instance.storeKey(pos))
	}
	for _, grow := range []bool{false, true} {
		for _, w := range plan.writes {
			if (w.delta > 0) != grow {
				continue
			}
			if err := h.store.SetData(exp, ev.instance.storeKey(w.pos), w.data, w.present); err != nil {
				// validate checked ownership and the quota, so the store disagrees with it.
				h.log.Error("validated data write failed", "experience", exp, "pos", w.pos, "error", err)
			}
		}
		for _, write := range plan.states {
			if (write.delta > 0) != grow {
				continue
			}
			if err := h.store.setState(exp, write.address, write.key, write.data, write.present); err != nil {
				return nil, err
			}
		}
	}
	for _, w := range plan.slots {
		inv, slot := slotHolder(actor.(*player.Player), w.slot)
		if err := inv.SetItem(slot, w.stack); err != nil {
			h.log.Error("validated slot write failed", "experience", exp, "slot", w.slot, "error", err)
		}
	}
	for _, w := range plan.containers {
		if err := w.inv.SetItem(w.slot, w.stack); err != nil {
			h.log.Error("validated container write failed", "experience", exp, "pos", w.pos, "slot", w.slot, "error", err)
		}
	}
	for _, w := range plan.powers {
		h.applyPower(tx, exp, ev.instance, w)
	}
	for _, drop := range plan.drops {
		tx.AddEntity(entity.NewItem(world.EntitySpawnOpts{Position: drop.pos.Vec3Centre()}, drop.stack))
	}
	for _, update := range plan.updates {
		pos := update.Pos.cube()
		// A later op of the result may have replaced the block; only its own block is updated.
		if b, _, ok := ownBlock(tx.Block(pos)); ok && b.t.exp == exp {
			tx.ScheduleBlockUpdate(pos, b, time.Duration(update.Ticks)*tickDuration)
		}
	}
	if timers != nil {
		h.simulation.timers[simulationKey{exp, ev.instance.handle}] = timers
	}
	h.applyEntities(tx, exp, ev, actor, ops)
	// Death can dismount the actor, so entity operations must finish first.
	if plan.damage != nil {
		plan.damage.apply(actor)
	}
	// Entity operations may move the actor and reset rider velocity. Damage comes first, as in
	// Dragonfly's attacks, so a knockback skips an actor it killed.
	if plan.motion != nil {
		plan.motion.apply(actor)
	}
	if plan.pass {
		passInteraction(actor, ev)
	}
	var sends []*SendClientOp
	for _, op := range ops {
		switch {
		case op.Tell != nil:
			h.tell.tell(actor, op.Tell.Text)
		case op.SendClient != nil:
			sends = append(sends, op.SendClient)
		}
	}
	return sends, nil
}

// current validates retained cells and rejected network boundaries, then resolves the actor.
// A boundary that gains an owned network member makes the callback's topology stale.
func (h *Host) current(tx *world.Tx, exp string, ev event, snap snapshot) (world.Entity, error) {
	if !h.playerCurrent(ev) {
		return nil, fmt.Errorf("%w: player location epoch changed", errStale)
	}
	return h.currentWorld(tx, exp, ev, snap)
}

// currentWorld validates transaction-owned state after a coordinator has fenced player admission.
func (h *Host) currentWorld(tx *world.Tx, exp string, ev event, snap snapshot) (world.Entity, error) {
	if snap.req.Info.Context != nil && !h.store.statesCurrent(exp, stateAddresses(ev.instance.handle.ID, ev.storePrincipal(snap.req.Actor)), snap.req.Info.Context.Stores) {
		return nil, fmt.Errorf("%w: private state changed", errStale)
	}
	if instance, ok := h.worlds.of(tx.World()); !ok || instance.handle != ev.instance.handle {
		return nil, fmt.Errorf("%w: world instance changed", errStale)
	}
	for _, was := range snap.cells {
		now := h.cellState(tx, exp, ev.instance, was.pos)
		if now.loaded != was.loaded || now.id != was.id || now.block != was.block ||
			now.overlays != was.overlays || now.hasToken != was.hasToken || now.token != was.token {
			return nil, fmt.Errorf("%w: the cell at %v changed", errStale, was.pos)
		}
	}
	for _, pos := range snap.networkBoundary {
		now := h.cellState(tx, exp, ev.instance, pos)
		if now.owned && now.block.t.network {
			return nil, fmt.Errorf("%w: network boundary at %v gained a member", errStale, pos)
		}
	}
	if ev.actor == nil {
		return nil, nil
	}
	for p := range tx.Players() {
		if p.H() == ev.actor {
			return p, nil
		}
	}
	return nil, fmt.Errorf("%w: actor %s is not in the world", errStale, ev.actor.UUID())
}

// simCell is a writable snapshot cell as the ops before the current one leave it. written is set
// once a data op has written it.
type simCell struct {
	id      string
	owned   bool
	dataLen uint64
	written bool
}

// slotWrite is a validated set_slot op: the actor's slot and the stack it gets, empty to clear
// it.
type slotWrite struct {
	slot  int
	stack item.Stack
}

// itemDrop is a validated drop_item op: the stack and where it drops.
type itemDrop struct {
	pos   cube.Pos
	stack item.Stack
}

// commitPlan is what validate found the ops to write, in their order. overlays holds the
// checked overlay list of each set_overlays op, by the op's index; pass is set when the result
// passes its interaction's click on.
type commitPlan struct {
	writes   []dataWrite
	slots    []slotWrite
	drops    []itemDrop
	updates  []*ScheduleUpdateOp
	states   []stateWrite
	overlays map[int]*overlayList
	pass     bool
	// containers are the validated set_container_slot ops, in their order.
	containers []containerWrite
	// powers are the validated set_redstone_power ops, in their order.
	powers []powerWrite
	// motion is the validated set_velocity or knock_back op, if any.
	motion *actorMotion
	// damage is the validated damage op, if any.
	damage *damageHit
}

// tickDuration is one game tick, which a scheduled update counts in.
const tickDuration = time.Second / 20

// slotsCurrent checks that every slot the result writes still holds the stack its snapshot did.
func slotsCurrent(actor world.Entity, snap snapshot, slots []slotWrite) error {
	if len(slots) == 0 {
		return nil
	}
	p, ok := actor.(*player.Player)
	if !ok {
		return fmt.Errorf("%w: the actor has no inventory", errStale)
	}
	for _, w := range slots {
		inv, slot := slotHolder(p, w.slot)
		now, _ := inv.Item(slot)
		if was := snap.slots[w.slot]; !now.Equal(was) {
			return fmt.Errorf("%w: slot %d changed from %v to %v", errStale, w.slot, was, now)
		}
	}
	return nil
}

// dataWrite is a validated data op: the data it writes at pos, absent unless present, and how
// many bytes it adds to the Experience's total, negative when it frees some.
type dataWrite struct {
	pos     cube.Pos
	data    []byte
	present bool
	delta   int64
}

// validate checks every op against the snapshot as the ops before it change it, by the rules the
// runtime enforced: writes stay on loaded snapshot cells in the anchor's chunk column, or for data
// and states reach the members of its network, set air or an own block over air or an own block,
// write data and states only to an own block, within the size limit and among its states, set the
// actor's slots and drop items only with stacks the Experience may make, and tell and send client
// messages only to the actor, within the tell and client message limits. A position has at most one
// data op, after its last block op. Like the runtime, it holds the quota to the result's net data,
// not to each write. It returns the data writes, slots and drops in their order.
func (h *Host) validate(exp string, ev event, snap snapshot, ops []Op) (commitPlan, error) {
	if len(ops) > maxStagedOps {
		return commitPlan{}, fmt.Errorf("%w: %d ops, at most %d", errInvalid, len(ops), maxStagedOps)
	}
	column := func(pos cube.Pos) [2]int { return [2]int{pos[0] >> 4, pos[2] >> 4} }
	cells := make(map[cube.Pos]*simCell, len(snap.cells))
	for _, c := range snap.cells {
		if c.loaded {
			cells[c.pos] = &simCell{id: c.id, owned: c.owned, dataLen: c.dataLen}
		}
	}
	members := make(map[cube.Pos]bool)
	if snap.req.Network != nil {
		for _, pos := range snap.req.Network.Blocks {
			members[pos.cube()] = true
		}
	}
	// writable is the cell an op writes: in the anchor's chunk column, or for data and states a
	// member of its network.
	writable := func(i int, pos BlockPos, network bool) (*simCell, error) {
		p := pos.cube()
		if c, ok := cells[p]; ok && (column(p) == column(ev.anchor) || network && members[p]) {
			return c, nil
		}
		return nil, fmt.Errorf("%w: op %d writes %v, outside the write scope", errInvalid, i, pos)
	}
	var actorID string
	if ev.actor != nil {
		actorID = ev.actor.UUID().String()
	}
	// The snapshot cells are current, so the store's total counts their data.
	used := int64(dataQuota - h.store.Budget(exp))
	var plan commitPlan
	tells, sends := 0, 0
	for i, op := range ops {
		switch {
		case op.Entity != nil:
			// Checked against the live world transaction before any mutation.
		case op.Schedule != nil || op.CancelSchedule != nil:
			// Checked together under the simulation lock before any mutation.
		case op.World != nil:
			return commitPlan{}, fmt.Errorf("%w: lifecycle result in block commit", errInvalid)
		case op.StoreWrite != nil:
			write, err := h.validateStateWrite(ev, snap, op.StoreWrite, plan.states)
			if err != nil {
				return commitPlan{}, err
			}
			used += write.delta
			plan.states = append(plan.states, write)
		case op.SetBlock != nil:
			c, err := writable(i, op.SetBlock.Pos, false)
			if err != nil {
				return commitPlan{}, err
			}
			if c.id != airID && !c.owned {
				return commitPlan{}, fmt.Errorf("%w: op %d sets a block over %s, which is not its own",
					errInvalid, i, c.id)
			}
			if c.written {
				return commitPlan{}, fmt.Errorf("%w: op %d sets a block whose data an earlier op wrote", errInvalid, i)
			}
			id := op.SetBlock.ID
			if b, ok := h.reg.Lookup(id); id != airID && (!ok || b.t.exp != exp) {
				return commitPlan{}, fmt.Errorf("%w: op %d sets %q, which is not its own block", errInvalid, i, id)
			}
			used -= int64(c.dataLen)
			*c = simCell{id: id, owned: id != airID}
		case op.SetBlockData != nil:
			c, err := writable(i, op.SetBlockData.Pos, true)
			if err != nil {
				return commitPlan{}, err
			}
			if !c.owned {
				return commitPlan{}, fmt.Errorf("%w: op %d writes data to %s, which is not its own block",
					errInvalid, i, c.id)
			}
			if c.written {
				return commitPlan{}, fmt.Errorf("%w: op %d writes data that an earlier op wrote", errInvalid, i)
			}
			w := dataWrite{pos: op.SetBlockData.Pos.cube(), present: op.SetBlockData.Data != nil}
			if w.present {
				if w.data, err = hex.DecodeString(*op.SetBlockData.Data); err != nil {
					return commitPlan{}, fmt.Errorf("%w: op %d data: %v", errInvalid, i, err)
				}
			}
			n := uint64(len(w.data))
			if n > maxBlockDataBytes {
				return commitPlan{}, fmt.Errorf("%w: op %d writes %d bytes of data, at most %d",
					errInvalid, i, n, maxBlockDataBytes)
			}
			w.delta = int64(n) - int64(c.dataLen)
			used += w.delta
			c.dataLen, c.written = n, true
			plan.writes = append(plan.writes, w)
		case op.Tell != nil:
			text := op.Tell.Text
			tells++
			switch {
			case ev.actor == nil || op.Tell.Player != actorID:
				return commitPlan{}, fmt.Errorf("%w: op %d tells %s, who is not the actor", errInvalid, i, op.Tell.Player)
			case tells > maxTells:
				return commitPlan{}, fmt.Errorf("%w: more than %d tells", errInvalid, maxTells)
			case len(text) > maxTellBytes:
				return commitPlan{}, fmt.Errorf("%w: op %d tells %d bytes, at most %d", errInvalid, i, len(text), maxTellBytes)
			case strings.ContainsFunc(text, func(r rune) bool { return unicode.IsControl(r) || r == formattingPrefix }):
				return commitPlan{}, fmt.Errorf("%w: op %d tells a control or formatting character", errInvalid, i)
			}
		case op.SendClient != nil:
			sends++
			switch {
			case ev.actor == nil || op.SendClient.Player != actorID:
				return commitPlan{}, fmt.Errorf("%w: op %d sends a client message to %s, who is not the actor",
					errInvalid, i, op.SendClient.Player)
			case sends > maxClientSends:
				return commitPlan{}, fmt.Errorf("%w: more than %d client messages", errInvalid, maxClientSends)
			}
		case op.SetBlockState != nil:
			c, err := writable(i, op.SetBlockState.Pos, true)
			if err != nil {
				return commitPlan{}, err
			}
			b, ok := h.reg.Lookup(c.id)
			if !c.owned || !ok || b.t.exp != exp {
				return commitPlan{}, fmt.Errorf("%w: op %d sets states of %s, which is not its own block",
					errInvalid, i, c.id)
			}
			if len(op.SetBlockState.States) == 0 {
				return commitPlan{}, fmt.Errorf("%w: op %d sets no states", errInvalid, i)
			}
			if _, err := b.withStates(op.SetBlockState.States); err != nil {
				return commitPlan{}, fmt.Errorf("%w: op %d: %v", errInvalid, i, err)
			}
		case op.SetSlot != nil:
			slot := int(op.SetSlot.Slot)
			if snap.slots == nil || slot >= inventorySlots {
				return commitPlan{}, fmt.Errorf("%w: op %d sets slot %d of no inventory", errInvalid, i, slot)
			}
			w := slotWrite{slot: slot}
			if op.SetSlot.Stack != nil {
				var err error
				if w.stack, err = h.reg.makeStack(exp, *op.SetSlot.Stack); err != nil {
					return commitPlan{}, fmt.Errorf("%w: op %d: %v", errInvalid, i, err)
				}
			}
			if slot == inventorySlots-1 && !canOffHand(w.stack) {
				return commitPlan{}, fmt.Errorf("%w: op %d puts an ineligible item in the offhand", errInvalid, i)
			}
			plan.slots = append(plan.slots, w)
		case op.DropItem != nil:
			if _, err := writable(i, op.DropItem.Pos, false); err != nil {
				return commitPlan{}, err
			}
			stack, err := h.reg.makeStack(exp, op.DropItem.Stack)
			if err != nil {
				return commitPlan{}, fmt.Errorf("%w: op %d: %v", errInvalid, i, err)
			}
			plan.drops = append(plan.drops, itemDrop{pos: op.DropItem.Pos.cube(), stack: stack})
		case op.ScheduleUpdate != nil:
			c, err := writable(i, op.ScheduleUpdate.Pos, true)
			if err != nil {
				return commitPlan{}, err
			}
			switch ticks := op.ScheduleUpdate.Ticks; {
			case !c.owned:
				return commitPlan{}, fmt.Errorf("%w: op %d schedules an update of %s, which is not its own block",
					errInvalid, i, c.id)
			case ticks == 0 || ticks > maxScheduleTicks:
				return commitPlan{}, fmt.Errorf("%w: op %d schedules an update %d ticks on, 1 to %d",
					errInvalid, i, ticks, maxScheduleTicks)
			case len(plan.updates) == maxScheduledUpdates:
				return commitPlan{}, fmt.Errorf("%w: more than %d scheduled updates", errInvalid, maxScheduledUpdates)
			}
			plan.updates = append(plan.updates, op.ScheduleUpdate)
		case op.SetOverlays != nil:
			c, err := writable(i, op.SetOverlays.Pos, true)
			if err != nil {
				return commitPlan{}, err
			}
			b, ok := h.reg.Lookup(c.id)
			if !c.owned || !ok || b.t.exp != exp {
				return commitPlan{}, fmt.Errorf("%w: op %d sets the overlays of %s, which is not its own block",
					errInvalid, i, c.id)
			}
			list, err := b.t.overlays.check(op.SetOverlays.Overlays)
			if err != nil {
				return commitPlan{}, fmt.Errorf("%w: op %d: %v", errInvalid, i, err)
			}
			if plan.overlays == nil {
				plan.overlays = make(map[int]*overlayList)
			}
			plan.overlays[i] = list
		case op.PassInteraction != nil:
			switch {
			case ev.call.Interact == nil || ev.interaction == nil:
				return commitPlan{}, fmt.Errorf("%w: op %d passes on the click of no interaction", errInvalid, i)
			case plan.pass:
				return commitPlan{}, fmt.Errorf("%w: op %d passes the click on again", errInvalid, i)
			}
			plan.pass = true
		case op.SetContainerSlot != nil:
			w, err := h.containerWrite(exp, snap, op.SetContainerSlot)
			if err != nil {
				return commitPlan{}, fmt.Errorf("%w: op %d: %v", errInvalid, i, err)
			}
			plan.containers = append(plan.containers, w)
		case op.SetRedstonePower != nil:
			c, err := writable(i, op.SetRedstonePower.Pos, true)
			if err != nil {
				return commitPlan{}, err
			}
			w, err := h.powerWriteOf(exp, c, op.SetRedstonePower)
			if err != nil {
				return commitPlan{}, fmt.Errorf("%w: op %d %v", errInvalid, i, err)
			}
			plan.powers = append(plan.powers, w)
		case op.SetVelocity != nil || op.KnockBack != nil:
			motion, err := motionOf(op, actorID, plan.motion)
			if err != nil {
				return commitPlan{}, fmt.Errorf("%w: op %d %v", errInvalid, i, err)
			}
			plan.motion = motion
		case op.Damage != nil:
			hit, err := damageOf(exp, op.Damage, actorID, plan.damage)
			if err != nil {
				return commitPlan{}, fmt.Errorf("%w: op %d %v", errInvalid, i, err)
			}
			plan.damage = hit
		default:
			return commitPlan{}, fmt.Errorf("%w: op %d is empty", errInvalid, i)
		}
	}
	if used > dataQuota {
		return commitPlan{}, fmt.Errorf("%w: its data exceeds the quota by %d bytes", errInvalid, used-dataQuota)
	}
	return plan, nil
}

package main

import (
	"errors"
	"io"
	"log/slog"
	"path/filepath"
	"testing"

	"github.com/df-mc/dragonfly/server"
	"github.com/df-mc/dragonfly/server/block"
	"github.com/df-mc/dragonfly/server/entity"
	"github.com/df-mc/dragonfly/server/entity/effect"
	"github.com/df-mc/dragonfly/server/item"
	"github.com/df-mc/dragonfly/server/item/inventory"
	"github.com/df-mc/dragonfly/server/player"
	"github.com/df-mc/dragonfly/server/player/playerdb"
	"github.com/df-mc/dragonfly/server/world"
	"github.com/df-mc/goleveldb/leveldb"
	"github.com/go-gl/mathgl/mgl64"
	"github.com/google/uuid"
)

func TestOpaqueOverdrawKeepsPlayerProviderFallback(t *testing.T) {
	cfg := settings{
		dir: t.TempDir(), addr: "127.0.0.1:0",
		gameMode: "creative", diff: "normal", opaqueOverdraw: true,
	}
	conf, err := cfg.userConfig().Config(slog.New(slog.NewTextHandler(io.Discard, nil)))
	if err != nil {
		t.Fatal(err)
	}
	cfg.configureLocalPlayers(&conf)
	if conf.PlayerProvider != nil {
		t.Fatalf("disabled player storage must keep Dragonfly's no-op fallback, got %T", conf.PlayerProvider)
	}
}

func TestSavedPlayerKeepsDataAndMode(t *testing.T) {
	for _, tc := range []struct {
		saved, launcher string
	}{
		{"survival", "creative"},
		{"adventure", "survival"},
		{"creative", "survival"},
	} {
		t.Run(tc.saved+"_saved_in_"+tc.launcher, func(t *testing.T) {
			dir := filepath.Join(t.TempDir(), "players")
			w := world.Config{}.New()
			defer w.Close()
			lookup := func(world.Dimension) *world.World { return w }
			id := uuid.New()
			savedMode, _ := (settings{gameMode: tc.saved}).worldGameMode()
			data := newTestPlayerConfig(id, "Host", savedMode)
			data.Position = mgl64.Vec3{2, 70, -5}
			data.Health = 15
			data.Experience = 42
			if err := data.Inventory.SetItem(3, item.NewStack(block.Dirt{}, 7)); err != nil {
				t.Fatal(err)
			}
			provider, err := playerdb.NewProvider(dir)
			if err != nil {
				t.Fatal(err)
			}
			if err := provider.Save(id, data, w); err != nil {
				t.Fatal(err)
			}
			if err := provider.Close(); err != nil {
				t.Fatal(err)
			}

			provider, err = playerdb.NewProvider(dir)
			if err != nil {
				t.Fatal(err)
			}
			defer provider.Close()
			cfg := settings{gameMode: tc.launcher, diff: "hard"}
			cfg.applyTo(w)
			conf := server.Config{PlayerProvider: provider}
			cfg.configureLocalPlayers(&conf)
			loaded, loadedWorld, err := conf.PlayerProvider.Load(id, lookup)
			if err != nil {
				t.Fatal(err)
			}
			launcherMode, _ := cfg.worldGameMode()
			if loaded.GameMode != savedMode || w.DefaultGameMode() != launcherMode {
				t.Fatalf("saved mode = %v, world default = %v; want saved %v, default %v", loaded.GameMode, w.DefaultGameMode(), savedMode, launcherMode)
			}
			stack, _ := loaded.Inventory.Item(3)
			if loadedWorld != w || loaded.Position != data.Position || loaded.Health != data.Health || loaded.Experience != data.Experience || stack.Count() != 7 {
				t.Fatalf("restored host lost saved data: %+v, stack = %v", loaded, stack)
			}
			if err := conf.PlayerProvider.Save(id, loaded, loadedWorld); err != nil {
				t.Fatal(err)
			}
			saved, _, err := provider.Load(id, lookup)
			if err != nil || saved.GameMode != savedMode {
				t.Fatalf("saved mode = %v, err = %v, want %v", saved.GameMode, err, savedMode)
			}
		})
	}
}

func TestEntryModeRules(t *testing.T) {
	for _, tc := range []struct {
		name      string
		operator  bool
		returning bool
		saved     world.GameMode
		launcher  string
		want      world.GameMode
	}{
		{"first non-operator enters survival", false, false, nil, "creative", world.GameModeSurvival},
		{"returning non-operator keeps adventure", false, true, world.GameModeAdventure, "creative", world.GameModeAdventure},
		{"returning non-operator keeps creative", false, true, world.GameModeCreative, "survival", world.GameModeCreative},
		{"first operator gets launcher mode", true, false, nil, "adventure", world.GameModeAdventure},
		{"returning operator gets launcher mode", true, true, world.GameModeSurvival, "adventure", world.GameModeAdventure},
	} {
		t.Run(tc.name, func(t *testing.T) {
			store := withOps(t)
			if tc.operator {
				if _, err := store.Add("Host"); err != nil {
					t.Fatal(err)
				}
			}
			w := world.Config{Synchronous: true, Entities: entity.DefaultRegistry}.New()
			defer w.Close()
			provider, err := playerdb.NewProvider(filepath.Join(t.TempDir(), "players"))
			if err != nil {
				t.Fatal(err)
			}
			id := uuid.New()
			if tc.returning {
				if err := provider.Save(id, newTestPlayerConfig(id, "Host", tc.saved), w); err != nil {
					t.Fatal(err)
				}
			}
			cfg := settings{gameMode: tc.launcher, diff: "normal"}
			cfg.applyTo(w)
			conf := server.Config{PlayerProvider: provider}
			local := cfg.configureLocalPlayers(&conf)
			if local == nil {
				t.Fatal("missing player provider")
			}
			defer conf.PlayerProvider.Close()
			if got := joinWithEntryMode(t, w, conf.PlayerProvider, local, id, "Host"); got != tc.want {
				t.Fatalf("entry mode = %v, want %v", got, tc.want)
			}
		})
	}
}

// joinWithEntryMode creates a player with the mode Dragonfly assigns after
// loading player data and applies the server's entry rule.
func joinWithEntryMode(t *testing.T, w *world.World, provider player.Provider, local *localPlayerProvider, id uuid.UUID, name string) world.GameMode {
	t.Helper()
	data, _, err := provider.Load(id, func(world.Dimension) *world.World { return w })
	mode := w.DefaultGameMode()
	if err == nil {
		mode = data.GameMode
	} else if !errors.Is(err, leveldb.ErrNotFound) {
		t.Fatalf("load %s: %v", name, err)
	}
	var got world.GameMode
	task := w.Do(func(tx *world.Tx) {
		handle := world.EntitySpawnOpts{ID: id, Position: mgl64.Vec3{0, 10, 0}}.New(player.Type, player.Config{Name: name, GameMode: mode})
		p := tx.AddEntity(handle).(*player.Player)
		p.Handle(&localPlayerHandler{})
		local.applyEntryMode(p)
		got = p.GameMode()
	})
	if err := task.Err(); err != nil {
		t.Fatal(err)
	}
	return got
}

// newTestPlayerConfig returns player data complete enough for playerdb to save.
func newTestPlayerConfig(id uuid.UUID, name string, mode world.GameMode) player.Config {
	return player.Config{
		UUID: id, Name: name, GameMode: mode,
		Inventory: inventory.New(36, nil), OffHand: inventory.New(1, nil),
		Armour: inventory.NewArmour(nil), EnderChestInventory: inventory.New(27, nil),
	}
}

// A full food bar must not restore health, while effect healing still works.
func TestLocalPlayerDoesNotRegenerateFromFood(t *testing.T) {
	withPlayer(t, world.GameModeSurvival, func(tx *world.Tx, p *player.Player) {
		p.Hurt(4, entity.VoidDamageSource{})
		damaged := p.Health()
		if damaged >= p.MaxHealth() {
			t.Fatalf("fixture did not lower health: %v/%v", damaged, p.MaxHealth())
		}
		for _, src := range []entity.FoodHealingSource{{}, {QuickRegeneration: true}} {
			if got := p.Heal(1, src); got != 0 || p.Health() != damaged {
				t.Fatalf("food healing %+v restored %v health, health = %v, want %v", src, got, p.Health(), damaged)
			}
		}
		p.Tick(tx, 0)
		if p.Health() != damaged {
			t.Fatalf("food tick regenerated health from %v to %v", damaged, p.Health())
		}
		if got := p.Heal(1, effect.RegenerationHealingSource{}); got != 1 || p.Health() != damaged+1 {
			t.Fatalf("regeneration effect healed %v, health = %v, want %v", got, p.Health(), damaged+1)
		}
	})
}

func TestNewLocalPlayerKeepsWorldDefault(t *testing.T) {
	provider, err := playerdb.NewProvider(filepath.Join(t.TempDir(), "players"))
	if err != nil {
		t.Fatal(err)
	}
	conf := server.Config{PlayerProvider: provider}
	cfg := settings{gameMode: "creative", diff: "normal"}
	cfg.configureLocalPlayers(&conf)
	defer conf.PlayerProvider.Close()
	w := world.Config{}.New()
	defer w.Close()
	cfg.applyTo(w)
	data, loadedWorld, err := conf.PlayerProvider.Load(uuid.New(), func(world.Dimension) *world.World { return w })
	if !errors.Is(err, leveldb.ErrNotFound) || loadedWorld != nil || data.GameMode != nil {
		t.Fatalf("new player must still use Dragonfly's defaults: %+v, %v, %v", data, loadedWorld, err)
	}
	if w.DefaultGameMode() != world.GameModeCreative {
		t.Fatalf("default = %v, want creative", w.DefaultGameMode())
	}
}

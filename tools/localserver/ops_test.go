package main

import (
	"encoding/json"
	"os"
	"path/filepath"
	"slices"
	"testing"

	"github.com/df-mc/dragonfly/server/cmd"
	"github.com/df-mc/dragonfly/server/entity"
	"github.com/df-mc/dragonfly/server/player"
	"github.com/df-mc/dragonfly/server/world"
	"github.com/go-gl/mathgl/mgl64"
)

// withOps replaces the running server's operators with a temporary store for the test.
func withOps(t *testing.T) *opStore {
	t.Helper()
	previous := serverOps
	store := newOpStore(filepath.Join(t.TempDir(), opsFile))
	serverOps = store
	t.Cleanup(func() { serverOps = previous })
	return store
}

// withTwoPlayers runs f with alice and bob in a fresh synchronous world.
func withTwoPlayers(t *testing.T, f func(tx *world.Tx, alice, bob *player.Player)) {
	t.Helper()
	registerChatCommands()
	w := world.Config{Synchronous: true, Entities: entity.DefaultRegistry}.New()
	t.Cleanup(func() { _ = w.Close() })
	task := w.Do(func(tx *world.Tx) {
		spawn := func(name string, x float64) *player.Player {
			handle := world.EntitySpawnOpts{Position: mgl64.Vec3{x, 10, 0}}.New(player.Type, player.Config{Name: name, GameMode: world.GameModeSurvival})
			p := tx.AddEntity(handle).(*player.Player)
			p.Handle(&localPlayerHandler{})
			return p
		}
		f(tx, spawn("alice", 0), spawn("bob", 2))
	})
	if err := task.Err(); err != nil {
		t.Fatal(err)
	}
}

func TestOpStoreKeepsSortedUniqueNames(t *testing.T) {
	path := filepath.Join(t.TempDir(), opsFile)
	store := newOpStore(path)
	if added, err := store.EnsureFirst("Alice"); err != nil || !added {
		t.Fatalf("EnsureFirst(Alice) = %v, %v", added, err)
	}
	if added, err := store.EnsureFirst("Bob"); err != nil || added {
		t.Fatalf("EnsureFirst(Bob) after first operator = %v, %v", added, err)
	}
	if added, err := store.Add("bob"); err != nil || !added {
		t.Fatalf("Add(bob) = %v, %v", added, err)
	}
	if added, err := store.Add("ALICE"); err != nil || added {
		t.Fatalf("Add(ALICE) duplicate = %v, %v", added, err)
	}
	if !store.Has("BOB") || !store.Has(" alice ") {
		t.Fatal("operator lookup must ignore case and surrounding space")
	}
	data, err := os.ReadFile(path)
	if err != nil {
		t.Fatal(err)
	}
	var names []string
	if err := json.Unmarshal(data, &names); err != nil {
		t.Fatal(err)
	}
	if want := []string{"Alice", "bob"}; !slices.Equal(names, want) {
		t.Fatalf("saved operators = %q, want %q", names, want)
	}
	reloaded, err := loadOps(path)
	if err != nil {
		t.Fatal(err)
	}
	if !reloaded.Has("Bob") || reloaded.Has("Carol") {
		t.Fatal("reloaded operator list lost or invented names")
	}
}

func TestLoadOpsRejectsMalformedFile(t *testing.T) {
	path := filepath.Join(t.TempDir(), opsFile)
	if err := os.WriteFile(path, []byte("{"), 0o600); err != nil {
		t.Fatal(err)
	}
	if _, err := loadOps(path); err == nil {
		t.Fatal("malformed operator file must fail")
	}
}

func TestGameModeRequiresOperator(t *testing.T) {
	withOps(t)
	withPlayer(t, world.GameModeSurvival, func(tx *world.Tx, p *player.Player) {
		c, ok := cmd.ByAlias("gamemode")
		if !ok {
			t.Fatal("/gamemode is not registered")
		}
		if len(c.Runnables(p)) != 0 {
			t.Fatal("non-operator must not see /gamemode")
		}
		runCommand(t, tx, p, "gamemode", "creative")
		if p.GameMode() != world.GameModeSurvival {
			t.Fatalf("non-operator /gamemode changed mode to %T", p.GameMode())
		}
	})
}

func TestGameModeCommandSetsModesAndTargets(t *testing.T) {
	store := withOps(t)
	withPlayer(t, world.GameModeSurvival, func(tx *world.Tx, p *player.Player) {
		if _, err := store.Add(p.Name()); err != nil {
			t.Fatal(err)
		}
		for _, tc := range []struct {
			args string
			want world.GameMode
		}{
			{"creative", world.GameModeCreative},
			{"adventure", world.GameModeAdventure},
			{"spectator", world.GameModeSpectator},
			{"survival", world.GameModeSurvival},
		} {
			runCommand(t, tx, p, "gamemode", tc.args)
			if p.GameMode() != tc.want {
				t.Fatalf("/gamemode %s left %T, want %T", tc.args, p.GameMode(), tc.want)
			}
		}
		runCommand(t, tx, p, "gamemode", "creative @s")
		if p.GameMode() != world.GameModeCreative {
			t.Fatalf("/gamemode creative @s left %T", p.GameMode())
		}
		runCommand(t, tx, p, "gamemode", "hardcore")
		if p.GameMode() != world.GameModeCreative {
			t.Fatalf("invalid /gamemode changed mode to %T", p.GameMode())
		}
	})
}

func TestOpCommandGrantsOperatorAndGameMode(t *testing.T) {
	store := withOps(t)
	withTwoPlayers(t, func(tx *world.Tx, alice, bob *player.Player) {
		runCommand(t, tx, alice, "op", "bob")
		if store.Has("bob") {
			t.Fatal("non-operator /op granted operator status")
		}
		if _, err := store.Add("alice"); err != nil {
			t.Fatal(err)
		}
		runCommand(t, tx, alice, "op", "bob")
		if !store.Has("bob") {
			t.Fatal("/op bob did not grant operator status")
		}
		runCommand(t, tx, bob, "gamemode", "creative")
		if bob.GameMode() != world.GameModeCreative {
			t.Fatalf("new operator /gamemode left %T", bob.GameMode())
		}
		runCommand(t, tx, alice, "gamemode", "adventure bob")
		if bob.GameMode() != world.GameModeAdventure || alice.GameMode() != world.GameModeSurvival {
			t.Fatalf("targeted /gamemode changed alice=%T bob=%T", alice.GameMode(), bob.GameMode())
		}
		runCommand(t, tx, alice, "gamemode", "spectator @a")
		if alice.GameMode() != world.GameModeSpectator || bob.GameMode() != world.GameModeSpectator {
			t.Fatalf("/gamemode spectator @a left alice=%T bob=%T", alice.GameMode(), bob.GameMode())
		}
		reloaded, err := loadOps(store.path)
		if err != nil {
			t.Fatal(err)
		}
		if !reloaded.Has("alice") || !reloaded.Has("bob") {
			t.Fatal("granted operators were not persisted")
		}
	})
}

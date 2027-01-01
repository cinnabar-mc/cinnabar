package main

import (
	"encoding/json"
	"errors"
	"fmt"
	"io/fs"
	"maps"
	"os"
	"slices"
	"strings"
	"sync"

	"github.com/df-mc/dragonfly/server/cmd"
	"github.com/df-mc/dragonfly/server/player"
	"github.com/df-mc/dragonfly/server/world"
)

// opsFile holds the local server's operators beside its world data.
const opsFile = "ops.json"

// serverOps is the running server's operator list. Tests may replace it with a temporary store.
var serverOps = newOpStore("")

// opStore maps lower-cased player names to their display names so lookups ignore case.
// An empty path keeps the list in memory only.
type opStore struct {
	mu    sync.Mutex
	path  string
	names map[string]string
}

// newOpStore returns an empty operator store persisted at path, or memory-only when path is empty.
func newOpStore(path string) *opStore {
	return &opStore{path: path, names: map[string]string{}}
}

// loadOps reads the operator list at path; a missing file is an empty list.
func loadOps(path string) (*opStore, error) {
	store := newOpStore(path)
	data, err := os.ReadFile(path)
	if errors.Is(err, fs.ErrNotExist) {
		return store, nil
	}
	if err != nil {
		return nil, fmt.Errorf("read operators: %w", err)
	}
	var names []string
	if err := json.Unmarshal(data, &names); err != nil {
		return nil, fmt.Errorf("decode %s: %w", path, err)
	}
	for _, name := range names {
		if name = strings.TrimSpace(name); name != "" {
			store.names[strings.ToLower(name)] = name
		}
	}
	return store, nil
}

// initOps loads the operator list at path into the running server.
func initOps(path string) error {
	store, err := loadOps(path)
	if err != nil {
		return err
	}
	serverOps = store
	return nil
}

// Has reports whether name is listed as an operator, ignoring case.
func (s *opStore) Has(name string) bool {
	s.mu.Lock()
	defer s.mu.Unlock()
	_, ok := s.names[strings.ToLower(strings.TrimSpace(name))]
	return ok
}

// Add grants operator status to name and saves the list.
func (s *opStore) Add(name string) (bool, error) {
	return s.add(name, func() bool { return true })
}

// EnsureFirst grants operator status to name only while no operator is listed.
func (s *opStore) EnsureFirst(name string) (bool, error) {
	return s.add(name, func() bool { return len(s.names) == 0 })
}

// add grants name when allow reports true and name is not already listed.
func (s *opStore) add(name string, allow func() bool) (bool, error) {
	name = strings.TrimSpace(name)
	if name == "" {
		return false, errors.New("operator name is empty")
	}
	s.mu.Lock()
	defer s.mu.Unlock()
	key := strings.ToLower(name)
	if _, ok := s.names[key]; ok || !allow() {
		return false, nil
	}
	next := maps.Clone(s.names)
	next[key] = name
	if err := s.save(next); err != nil {
		return false, err
	}
	s.names = next
	return true, nil
}

// save writes names in lower-cased key order to the store's file.
func (s *opStore) save(names map[string]string) error {
	if s.path == "" {
		return nil
	}
	list := make([]string, 0, len(names))
	for _, key := range slices.Sorted(maps.Keys(names)) {
		list = append(list, names[key])
	}
	data, err := json.MarshalIndent(list, "", "  ")
	if err != nil {
		return err
	}
	if err := os.WriteFile(s.path, append(data, '\n'), 0o644); err != nil {
		return fmt.Errorf("write operators: %w", err)
	}
	return nil
}

// opOnly reports whether src may run operator commands. Players must be listed as
// operators; non-player sources such as a console count as operators.
func opOnly(src cmd.Source) bool {
	p, ok := src.(*player.Player)
	return !ok || serverOps.Has(p.Name())
}

// opPlayer is the /op argument.
type opPlayer struct {
	Players []cmd.Target `cmd:"player"`
}

// Allow restricts /op to operators.
func (opPlayer) Allow(src cmd.Source) bool { return opOnly(src) }

// Run grants operator status to every player target.
func (o opPlayer) Run(_ cmd.Source, out *cmd.Output, _ *world.Tx) {
	for _, target := range o.Players {
		p, ok := target.(*player.Player)
		if !ok {
			out.Error("only players can be operators")
			continue
		}
		added, err := serverOps.Add(p.Name())
		if err != nil {
			out.Errorf("grant operator to %s: %v", p.Name(), err)
			continue
		}
		if added {
			out.Printf("%s is now an operator", p.Name())
		} else {
			out.Printf("%s is already an operator", p.Name())
		}
	}
}

// gameModes maps /gamemode names to Dragonfly game modes in completion order.
var gameModes = []struct {
	name string
	mode world.GameMode
}{
	{"survival", world.GameModeSurvival},
	{"creative", world.GameModeCreative},
	{"adventure", world.GameModeAdventure},
	{"spectator", world.GameModeSpectator},
}

// gameModeName is the /gamemode argument.
type gameModeName string

func (gameModeName) Type() string { return "GameMode" }

func (gameModeName) Options(cmd.Source) []string {
	options := make([]string, len(gameModes))
	for i, gm := range gameModes {
		options[i] = gm.name
	}
	return options
}

// gameModeForName maps a /gamemode argument to its Dragonfly game mode.
func gameModeForName(name string) (world.GameMode, bool) {
	for _, gm := range gameModes {
		if gm.name == name {
			return gm.mode, true
		}
	}
	return nil, false
}

// gameModeCommand changes the sender's game mode, or the named players'.
type gameModeCommand struct {
	Mode    gameModeName               `cmd:"mode"`
	Players cmd.Optional[[]cmd.Target] `cmd:"player"`
}

// Allow restricts /gamemode to operators.
func (gameModeCommand) Allow(src cmd.Source) bool { return opOnly(src) }

// Run applies the requested vanilla game mode.
func (g gameModeCommand) Run(src cmd.Source, out *cmd.Output, _ *world.Tx) {
	mode, ok := gameModeForName(string(g.Mode))
	if !ok {
		out.Errorf("unknown game mode %q", g.Mode)
		return
	}
	targets := g.Players.LoadOr(nil)
	if len(targets) == 0 {
		p, ok := src.(*player.Player)
		if !ok {
			out.Error("name a player: only players can change their own game mode")
			return
		}
		targets = []cmd.Target{p}
	}
	for _, target := range targets {
		p, ok := target.(*player.Player)
		if !ok {
			out.Error("only players have a game mode")
			continue
		}
		p.SetGameMode(mode)
		out.Printf("%s's game mode set to %s", p.Name(), g.Mode)
	}
}

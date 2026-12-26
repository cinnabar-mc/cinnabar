package main

import (
	"errors"
	"flag"
	"fmt"
	"io"
	"path/filepath"
	"strings"

	"github.com/df-mc/dragonfly/server"
	"github.com/df-mc/dragonfly/server/world"

	extension "github.com/cinnabar-mc/cinnabar/tools/localserver/cinnabarext"
)

const defaultChunkWorkers = 4

// localChunkLoadsPerTick and localChunkTransactions replace Dragonfly's per-player chunk send
// budget of 4 chunk requests per tick and 8 blob cache transactions awaiting the client's
// ClientCacheBlobStatus. The loopback client acknowledges blobs within milliseconds, so the
// defaults only throttle join and fly-in streaming. Pending blob memory stays bounded by
// Dragonfly's per-session cap of 4,096 unacknowledged blobs.
const (
	localChunkLoadsPerTick = 32
	localChunkTransactions = 64
)

// serverKeyFile holds the private key that identifies a world's server to clients.
const serverKeyFile = "server_identity_key.pem"

const maxPlayers = 4 // one local player plus a reconnect overlapping its predecessor

// settings are the per-world options the core passes on the command line.
type settings struct {
	parityCapture                           string
	fogReset                                bool
	totemTest, totemTexture                 bool
	primitiveShapes, cameraTest, actorBurst bool
	containerTitleTest                      bool
	terrainFixture, terrainFixtureGenerate  bool
	actorBurstArtwork                       int
	entityGallery, entityGalleryAppearances string
	terrainFixtureRadius                    int
	blockGallery                            bool
	blockGalleryFilter                      string
	opaqueOverdraw                          bool
	holograms                               bool
	luckyBlock                              bool
	baseTextureIcon                         bool
	heldItemFixture                         bool
	materialShowcase                        bool
	dir, addr, name, gameMode, diff         string
	generator                               string
	chunkWorkers                            int
	// timeOfDay is the time of day every world opens at with its daylight cycle stopped, which
	// parseTimeOfDay reads; empty keeps the stored time and cycle.
	timeOfDay string
	// experiences is the directory of server Experience artifacts, empty for none; runtime is the
	// experience-runtime binary that runs them.
	experiences, runtime string
	// extensionKey, extensionAudience and extensionCXB offer client parts: the server key seed
	// file, the host:port players join by and the directory of .cxb bundles; empty for none.
	extensionKey, extensionAudience, extensionCXB string
	// extensionMedia is a directory served over loopback HTTPS at extensionMediaAddr for client
	// part media; empty for none.
	extensionMedia, extensionMediaAddr string
	modArtifacts, modClients           []string
}

func parseSettings(args []string, stderr io.Writer) (settings, error) {
	var s settings
	flags := flag.NewFlagSet("bedrock-local-server", flag.ContinueOnError)
	flags.SetOutput(stderr)
	flags.StringVar(&s.parityCapture, "parity-capture", "", "write the first play session to a new CNBRCAP2 file")
	flags.BoolVar(&s.fogReset, "fog-reset", false, "run the fog stack fixture on join")
	flags.BoolVar(&s.terrainFixture, "terrain-fixture", false, "serve deterministic synthetic hills, caves, trees and water")
	flags.BoolVar(&s.blockGallery, "block-gallery", false, "serve every selected palette state in a labelled rendering gallery")
	flags.StringVar(&s.blockGalleryFilter, "block-gallery-filter", "*", "comma-separated block identifier globs, for example *stairs,*glass*")
	flags.BoolVar(&s.terrainFixtureGenerate, "terrain-fixture-generate", false, "generate a new synthetic terrain database and exit")
	flags.IntVar(&s.terrainFixtureRadius, "terrain-fixture-radius", terrainDefaultRadius, "synthetic pregeneration radius in chunks")
	flags.BoolVar(&s.primitiveShapes, "primitive-shapes", false, "emit a debug-shape gallery; /shapes, /shapes update, /shapes clear")
	flags.StringVar(&s.dir, "dir", "", "world data directory")
	flags.StringVar(&s.addr, "addr", "", "loopback TCP signaling address")
	flags.StringVar(&s.name, "name", "World", "world display name")
	flags.StringVar(&s.gameMode, "game-mode", "survival", "survival, creative or adventure")
	flags.StringVar(&s.diff, "difficulty", "normal", "peaceful, easy, normal or hard")
	flags.StringVar(&s.generator, "generator", "flat", "flat terrain")
	flags.StringVar(&s.timeOfDay, "time", "", "freeze every world at this time of day: ticks or "+strings.Join(timeNames(), ", "))
	flags.IntVar(&s.chunkWorkers, "chunk-workers", defaultChunkWorkers, "background chunk generation workers per dimension (1..16)")
	flags.BoolVar(&s.cameraTest, "camera-test", false, "enable /cameratest tutorial, firstperson, spline, inline, aim and clear fixtures")
	flags.BoolVar(&s.containerTitleTest, "container-title-test", false, "enable /containertitle filtered and raw actor-backed chest menu fixtures")
	flags.BoolVar(&s.totemTest, "totem-test", false, "enable /totemtest offhand, main, remote, empty, idle and staleecho fixtures")
	flags.BoolVar(&s.totemTexture, "totem-texture", false, "offer an original totem icon replacement for activation testing")
	flags.IntVar(&s.actorBurstArtwork, "actor-burst-artwork", 0, "offer an original resource pack with N textures; /actorburst N artwork")
	flags.BoolVar(&s.actorBurst, "actor-burst", false, "enable /actorburst N shared|skins|geometry|swing|strafe and /actorburst clear")
	flags.StringVar(&s.entityGallery, "entity-gallery", "", "actor registry file; enable /entitygallery [filter] [page] and /entitygallery clear")
	flags.StringVar(&s.entityGalleryAppearances, "entity-gallery-appearances", "", "optional JSON appearance cases for the entity gallery")
	flags.BoolVar(&s.luckyBlock, "lucky-block", false, "register a server-defined lucky block; /lucky places three ahead")
	flags.BoolVar(&s.baseTextureIcon, "base-texture-icon", false, "register fixture:base_texture_icon, whose pack icon names a base-game block texture")
	flags.BoolVar(&s.heldItemFixture, "held-item-fixture", false, "register fixture:held_* items that cover the default grip and each form of render offsets")
	flags.BoolVar(&s.materialShowcase, "material-showcase", false, "offer an original material showcase pack; /materialshowcase spawns its row")
	flags.BoolVar(&s.opaqueOverdraw, "opaque-overdraw", false, "generate a fixed foliage, forest canopy and cave rendering fixture")
	flags.BoolVar(&s.holograms, "holograms", false, fmt.Sprintf("spawn %d formatted floating labels; /holograms, /holograms freeze, /holograms clear", hologramCount))
	flags.StringVar(&s.experiences, "experiences", "", "directory of server Experience artifacts")
	flags.StringVar(&s.runtime, "experience-runtime", "", "experience-runtime binary; required with -experiences")
	flags.StringVar(&s.extensionKey, "extension-key", "", "server key seed file (cinnabar-cxb keygen) that signs the client part offer; the last offered revision is kept beside it")
	flags.StringVar(&s.extensionAudience, "extension-audience", "", "host:port that players join by, as the client canonicalizes it")
	flags.StringVar(&s.extensionCXB, "extension-cxb", "", "directory of client part bundles (.cxb) to offer")
	flags.StringVar(&s.extensionMedia, "extension-media", "", "directory of client part media served over loopback HTTPS; needs the -extension flags")
	flags.StringVar(&s.extensionMediaAddr, "extension-media-addr", extension.DefaultMediaAddr, "IPv4 loopback ip:port of the -extension-media server")
	if err := flags.Parse(args); err != nil {
		return settings{}, err
	}
	if s.entityGalleryAppearances != "" && s.entityGallery == "" {
		return settings{}, errors.New("-entity-gallery-appearances requires -entity-gallery")
	}
	if s.actorBurstArtwork < 0 || s.actorBurstArtwork > actorBurstLimit {
		return settings{}, fmt.Errorf("actor burst artwork must be 0..%d", actorBurstLimit)
	}
	if s.chunkWorkers < 1 || s.chunkWorkers > 16 {
		return settings{}, errors.New("chunk workers must be 1..16")
	}
	if s.generator != "flat" {
		return settings{}, fmt.Errorf("unsupported generator %q: only -generator flat is supported", s.generator)
	}
	if s.dir == "" || (s.addr == "" && !s.terrainFixtureGenerate) {
		return settings{}, errors.New("-dir and -addr are required; generation needs only -dir")
	}
	if s.terrainFixtureRadius < terrainMinRadius || s.terrainFixtureRadius > terrainMaxRadius {
		return settings{}, fmt.Errorf("terrain fixture radius must be %d..%d", terrainMinRadius, terrainMaxRadius)
	}
	if s.fogReset && (s.opaqueOverdraw || s.terrainFixture || s.terrainFixtureGenerate || s.blockGallery || s.gameMode == "creative") {
		return settings{}, errors.New("-fog-reset needs a damageable game mode and its own generator")
	}
	if s.opaqueOverdraw && (s.terrainFixture || s.terrainFixtureGenerate) {
		return settings{}, errors.New("-opaque-overdraw and -terrain-fixture select different generators")
	}
	if s.blockGallery && (s.opaqueOverdraw || s.terrainFixture || s.terrainFixtureGenerate) {
		return settings{}, errors.New("-block-gallery cannot be combined with another fixture generator")
	}
	if s.experiences != "" && s.runtime == "" {
		return settings{}, errors.New("-experience-runtime is required with -experiences")
	}
	if err := s.checkExtensionFlags(); err != nil {
		return settings{}, err
	}
	if _, err := s.worldGameMode(); err != nil {
		return settings{}, err
	}
	if _, err := s.worldDifficulty(); err != nil {
		return settings{}, err
	}
	if s.timeOfDay != "" {
		if _, err := parseTimeOfDay(s.timeOfDay); err != nil {
			return settings{}, err
		}
	}
	return s, nil
}

// checkExtensionFlags requires the -extension flags together or not at all, and -extension-media
// only with them.
func (s settings) checkExtensionFlags() error {
	flags := []struct{ name, value string }{
		{"-extension-key", s.extensionKey},
		{"-extension-audience", s.extensionAudience},
		{"-extension-cxb", s.extensionCXB},
	}
	var set, missing []string
	for _, f := range flags {
		if f.value == "" {
			missing = append(missing, f.name)
		} else {
			set = append(set, f.name)
		}
	}
	if len(set) > 0 && len(missing) > 0 {
		return fmt.Errorf("%s also needs %s", strings.Join(set, " and "), strings.Join(missing, " and "))
	}
	if s.extensionMedia != "" {
		if len(set) == 0 {
			return errors.New("-extension-media also needs -extension-key, -extension-audience and -extension-cxb")
		}
		if _, err := extension.MediaOrigin(s.extensionMediaAddr); err != nil {
			return err
		}
	}
	return nil
}

func (s settings) worldGameMode() (world.GameMode, error) {
	switch s.gameMode {
	case "survival":
		return world.GameModeSurvival, nil
	case "creative":
		return world.GameModeCreative, nil
	case "adventure":
		return world.GameModeAdventure, nil
	}
	return nil, fmt.Errorf("unknown game mode %q", s.gameMode)
}

func (s settings) worldDifficulty() (world.Difficulty, error) {
	switch s.diff {
	case "peaceful":
		return world.DifficultyPeaceful, nil
	case "easy":
		return world.DifficultyEasy, nil
	case "normal":
		return world.DifficultyNormal, nil
	case "hard":
		return world.DifficultyHard, nil
	}
	return nil, fmt.Errorf("unknown difficulty %q", s.diff)
}

// userConfig is an offline, loopback-only server whose data lives under s.dir.
func (s settings) userConfig() server.UserConfig {
	uc := server.DefaultConfig()
	uc.Network.Address = s.addr
	// Kept with the world, so a client asks whether to trust the server only once.
	uc.Network.NetherNet.KeyFile = filepath.Join(s.dir, serverKeyFile)
	uc.Network.NetherNet.UDPPorts = "" // chosen by the system, so servers can run side by side
	uc.Server.Name = s.name
	uc.Server.AuthEnabled = false
	uc.Server.DisableJoinQuitMessages = true
	uc.World.SaveData = true
	uc.World.Folder = filepath.Join(s.dir, "db")
	uc.Players.SaveData = true
	uc.Players.Folder = filepath.Join(s.dir, "players")
	uc.Players.MaxCount = maxPlayers
	uc.Players.MaximumChunkRadius = 255
	uc.Resources.Folder = s.resourcesDir()
	if s.opaqueOverdraw || s.blockGallery || s.fogReset {
		uc.World.SaveData = false
		uc.Players.SaveData = false
	}
	return uc
}

// resourcesDir is the directory of the resource packs Dragonfly loads.
func (s settings) resourcesDir() string {
	return filepath.Join(s.dir, "resources")
}

// configureChunkSending sets the per-player chunk send budget for the loopback client.
func configureChunkSending(conf *server.Config) {
	conf.ChunkLoadsPerTick = localChunkLoadsPerTick
	conf.MaxChunkTransactions = localChunkTransactions
}

// applyTo sets the world's gameplay defaults; they are re-applied on every start so the stored settings win over level.dat.
func (s settings) applyTo(worlds ...*world.World) {
	mode, _ := s.worldGameMode()
	difficulty, _ := s.worldDifficulty()
	for _, w := range worlds {
		w.SetDefaultGameMode(mode)
		w.SetDifficulty(difficulty)
		if s.fogReset {
			freezeTerrainFixture(w)
			w.SetSpawn(fogSpawn)
		}
		if s.terrainFixture {
			freezeTerrainFixture(w)
		}
		if s.opaqueOverdraw {
			freezeOpaqueOverdrawWorld(w)
		}
		if s.blockGallery {
			freezeTerrainFixture(w)
			if w.Dimension() == world.Overworld {
				w.SetSpawn((&blockGallery{}).DefaultSpawn(w.Dimension()))
			}
		}
		if s.timeOfDay != "" {
			ticks, _ := parseTimeOfDay(s.timeOfDay)
			freezeTime(w, ticks)
		}
	}
}

// Command bedrock-local-server hosts saved Dragonfly worlds with flat terrain,
// or opt-in synthetic terrain and opaque-overdraw fixtures.
// It prints "ready" once listening and reads "pause", "resume" and "stop" lines on stdin, and
// "experience reload <id>" lines when it hosts Experiences; stdin EOF and SIGINT/SIGTERM also stop
// it. Started with only -standby, it waits until a "start <JSON args>" line gives
// it a world. docs/experience-runtime.md describes the Experiences of -experiences and the client parts of
// the -extension flags.
package main

import (
	"context"
	"errors"
	"fmt"
	"io"
	"io/fs"
	"log/slog"
	"maps"
	"os"
	"os/signal"
	"path/filepath"
	"slices"
	"sync"
	"syscall"
	"time"

	"github.com/df-mc/dragonfly/server"
	"github.com/df-mc/dragonfly/server/world"
	"github.com/google/uuid"
	"github.com/sandertv/gophertunnel/minecraft/resource"

	extension "github.com/cinnabar-mc/cinnabar/tools/localserver/cinnabarext"
	"github.com/cinnabar-mc/cinnabar/tools/localserver/experience"
)

// experienceDataDir is the directory under -dir that holds the Experiences' private data.
const experienceDataDir = "experience-data"

// manifestFile marks an immediate subdirectory of -experiences as an artifact.
const manifestFile = "experience.toml"

func main() {
	if err := run(os.Args[1:], os.Stdin, os.Stdout, os.Stderr); err != nil {
		fmt.Fprintln(os.Stderr, "bedrock-local-server:", err)
		os.Exit(1)
	}
}

func run(args []string, stdin io.Reader, stdout, stderr io.Writer) (runErr error) {
	if len(args) > 0 && args[0] == "list-mod-clients" {
		return listModClients(args[1:], stdout)
	}
	if len(args) > 0 && args[0] == "export-mod-pack" {
		return exportModPack(args[1:])
	}
	standby := len(args) == 1 && args[0] == standbyFlag
	if standby {
		started, rest, ok, err := awaitStandbyStart(stdin)
		if err != nil || !ok {
			return err
		}
		args, stdin = started, rest
	}
	cfg, err := parseSettings(args, stderr)
	if err != nil {
		return err
	}
	var tap *parityTap
	if cfg.parityCapture != "" {
		tap, err = openParityTap(cfg.parityCapture, time.Now)
		if err != nil {
			return fmt.Errorf("open parity capture: %w", err)
		}
		defer func() { runErr = errors.Join(runErr, tap.close()) }()
	}
	if err := cfg.loadMods(); err != nil {
		return err
	}
	if cfg.terrainFixtureGenerate {
		return generateTerrainFixture(cfg, stdout)
	}
	if err := initOps(filepath.Join(cfg.dir, opsFile)); err != nil {
		return err
	}
	var gallery []entityAppearance
	if cfg.entityGallery != "" {
		gallery, err = loadEntityGallery(cfg.entityGallery, cfg.entityGalleryAppearances)
		if err != nil {
			return fmt.Errorf("prepare entity gallery: %w", err)
		}
	}
	if cfg.luckyBlock {
		registerLuckyBlock()
	}
	if cfg.baseTextureIcon {
		registerBaseTextureIcon()
	}
	if cfg.heldItemFixture {
		registerHeldItemFixture()
	}
	logger := slog.New(slog.NewTextHandler(stderr, nil))
	// The offer's marker pack must be written before the resource packs load.
	var ext *extension.Server
	if cfg.extensionKey != "" {
		if ext, err = startClientParts(cfg, logger); err != nil {
			return err
		}
		if cfg.extensionMedia != "" {
			media, err := startMedia(cfg, logger)
			if err != nil {
				return err
			}
			defer media.Close()
		}
	} else if err := extension.RemoveMarkerPack(cfg.resourcesDir()); err != nil {
		return err
	}
	var exps *experiences
	if cfg.experiences != "" || len(cfg.modArtifacts) > 0 {
		if exps, err = startExperiences(cfg, logger); err != nil {
			return err
		}
	} else if err := experience.CheckDisabled(filepath.Join(cfg.dir, experienceDataDir)); err != nil {
		return err
	}
	uc := cfg.userConfig()
	conf, err := uc.Config(logger)
	if err != nil {
		if exps != nil {
			err = errors.Join(err, exps.closeSupervisors())
		}
		return fmt.Errorf("configure server: %w", err)
	}
	if tap != nil {
		conf.Listeners[0] = tap.listener(uc)
	}
	if cfg.fogReset {
		if err := configureFogReset(&conf); err != nil {
			if exps != nil {
				err = errors.Join(err, exps.closeSupervisors())
			}
			return fmt.Errorf("prepare fog reset: %w", err)
		}
	}
	if cfg.actorBurstArtwork > 0 {
		pack, err := actorBurstArtworkPack(cfg.actorBurstArtwork)
		if err != nil {
			if exps != nil {
				err = errors.Join(err, exps.closeSupervisors())
			}
			return fmt.Errorf("prepare actor artwork fixture: %w", err)
		}
		conf.Resources = append(conf.Resources, pack)
	}
	if cfg.materialShowcase {
		pack, err := materialShowcasePack()
		if err != nil {
			if exps != nil {
				err = errors.Join(err, exps.closeSupervisors())
			}
			return fmt.Errorf("prepare material showcase fixture: %w", err)
		}
		conf.Resources = append(conf.Resources, pack)
		for i, listen := range conf.Listeners {
			conf.Listeners[i] = materialShowcaseListener(listen)
		}
	}
	if cfg.totemTexture {
		pack, err := totemTexturePack()
		if err != nil {
			if exps != nil {
				err = errors.Join(err, exps.closeSupervisors())
			}
			return fmt.Errorf("prepare totem texture fixture: %w", err)
		}
		conf.Resources = append(conf.Resources, pack)
	}
	if cfg.baseTextureIcon {
		pack, err := baseTextureIconPack()
		if err != nil {
			if exps != nil {
				err = errors.Join(err, exps.closeSupervisors())
			}
			return fmt.Errorf("prepare base texture icon fixture: %w", err)
		}
		// The first pack is the top of the stack, above the generated custom item pack.
		conf.Resources = append([]*resource.Pack{pack}, conf.Resources...)
	}
	if ext != nil {
		for i, listen := range conf.Listeners {
			conf.Listeners[i] = ext.Listener(listen)
		}
	}
	if cfg.heldItemFixture {
		for i, listen := range conf.Listeners {
			conf.Listeners[i] = heldItemFixtureListener(listen)
		}
	}
	if cfg.cameraTest {
		for i, listen := range conf.Listeners {
			conf.Listeners[i] = cameraTestListener(listen)
		}
	}
	if cfg.containerTitleTest {
		for i, listen := range conf.Listeners {
			conf.Listeners[i] = containerTitleListener(listen)
		}
	}
	if cfg.totemTest || cfg.totemTexture {
		for i, listen := range conf.Listeners {
			conf.Listeners[i] = totemTestListener(listen)
		}
	}
	if cfg.primitiveShapes {
		for i, listen := range conf.Listeners {
			conf.Listeners[i] = primitiveListener(listen)
		}
	}
	if cfg.actorBurst || cfg.actorBurstArtwork > 0 {
		for i, listen := range conf.Listeners {
			conf.Listeners[i] = actorBurstListener(listen, cfg.actorBurstArtwork)
		}
	}
	if cfg.entityGallery != "" {
		for i, listen := range conf.Listeners {
			conf.Listeners[i] = entityGalleryListener(listen, gallery)
		}
	}
	cfg.configureTerrainFixture(&conf)
	cfg.configureOpaqueOverdraw(&conf)
	if err := cfg.configureBlockGallery(&conf); err != nil {
		if exps != nil {
			err = errors.Join(err, exps.closeSupervisors())
		}
		return fmt.Errorf("prepare block gallery: %w", err)
	}
	if cfg.holograms {
		for i, listen := range conf.Listeners {
			conf.Listeners[i] = hologramListener(listen)
		}
	}
	conf.ChunkLoadWorkers = cfg.chunkWorkers
	configureChunkSending(&conf)
	ctx, stop := signal.NotifyContext(context.Background(), syscall.SIGINT, syscall.SIGTERM)
	defer stop()
	localPlayers := cfg.configureLocalPlayers(&conf)
	var host *experience.Host
	if exps != nil {
		var channels experience.ClientChannels
		if ext != nil {
			channels = ext
		}
		host = experience.NewHost(exps.reg, exps.store, exps.sups, filepath.Base(cfg.dir), channels, logger)
		provider, err := host.PlayerProvider(conf.PlayerProvider, filepath.Join(cfg.dir, "player-worlds"))
		if err != nil {
			return errors.Join(err, conf.PlayerProvider.Close(), host.Close())
		}
		conf.PlayerProvider = provider
	}
	var srv *server.Server
	for i, listen := range conf.Listeners {
		conf.Listeners[i] = flySpeedListener(listen, func(id uuid.UUID) (*world.EntityHandle, bool) {
			return srv.Player(id)
		})
	}
	var closeUnstarted func() error
	if exps != nil {
		conf.Entities = exps.reg.EntityRegistry()
	}
	srv, closeUnstarted = newLocalServer(conf)
	worlds := []*world.World{srv.World(), srv.Nether(), srv.End()}
	pauses := &pauseState{settings: cfg}
	for _, w := range worlds {
		pauses.WorldOpened(w)
	}
	cmds := commands{pause: pauses.request}
	var running sync.WaitGroup
	runCtx, stopRunning := context.WithCancel(context.Background())
	defer stopRunning()
	if exps != nil {
		if err := host.BindDefaultWorlds(worlds...); err != nil {
			return errors.Join(err, closeUnstarted(), host.Close())
		}
		if err := host.ConfigureWorlds(ctx, filepath.Join(cfg.dir, "experience-worlds"), pauses); err != nil {
			return errors.Join(err, closeUnstarted(), host.Close())
		}
		// Building the server registered its crafting recipes, after the helpers first loaded
		// without them: each loads again with them.
		for id := range exps.sups {
			if err := host.Reload(id); err != nil {
				logger.Error("experience reload with the server's recipes failed", "experience", id, "err", err)
			}
		}
		running.Go(func() { host.Run(runCtx) })
		running.Go(func() { exps.store.RunFlusher(runCtx) })
		cmds.pause = func(paused bool) {
			host.Pause(paused)
			pauses.request(paused)
		}
		cmds.reload = func(id string) {
			if err := host.Reload(id); err != nil {
				logger.Error("experience reload failed", "experience", id, "err", err)
				return
			}
			logger.Info("experience reloaded", "experience", id)
		}
	}
	if ext != nil {
		deliverClientPartEvents(ext, srv.Player, host, logger)
	}
	registerChatCommands()
	srv.Listen()
	accepting := make(chan struct{})
	go func() {
		defer close(accepting)
		for p := range srv.Accept() {
			handler := &localPlayerHandler{}
			if cfg.fogReset {
				handler.fog = &fogResetFixture{log: logger}
			}
			if host != nil {
				handler.host = host
			}
			p.Handle(handler)
			if granted, err := serverOps.EnsureFirst(p.Name()); err != nil {
				logger.Error("grant operator", "player", p.Name(), "err", err)
			} else if granted {
				logger.Info("granted operator to first player", "player", p.Name())
			}
			if localPlayers != nil {
				localPlayers.applyEntryMode(p)
			}
			if host != nil {
				host.PlayerJoined(p)
			}
		}
	}()
	fmt.Fprintln(stdout, "ready")

	serveCommands(ctx, stdin, cmds)
	var closeErr error
	if host != nil {
		drainCtx, cancel := context.WithTimeout(context.Background(), 10*time.Second)
		closeErr = host.Drain(drainCtx)
		cancel()
		stopRunning()
	}
	closeErr = errors.Join(closeErr, srv.Close())
	<-accepting
	if host != nil {
		// Callbacks have drained and player saves completed before guest worlds close.
		if err := host.Close(); err != nil {
			closeErr = errors.Join(closeErr, fmt.Errorf("close experiences: %w", err))
		}
		stopRunning()
		running.Wait()
	}
	return closeErr
}

// experiences are the started Experiences of -experiences: their supervisors by Experience id,
// their registered blocks, and the store of their private data.
type experiences struct {
	reg   *experience.Registry
	store *experience.Store
	sups  map[string]*experience.Supervisor
}

// startExperiences discovers the artifacts of cfg.experiences, opens the store under cfg.dir and
// starts one helper per artifact. It checks that every installed Experience and block is still
// provided, then registers the blocks before server.Config.New and records their IDs together.
// On error no helper is left running.
func startExperiences(cfg settings, log *slog.Logger) (_ *experiences, err error) {
	dirs := slices.Clone(cfg.modArtifacts)
	if cfg.experiences != "" {
		found, err := discoverArtifacts(cfg.experiences)
		if err != nil {
			return nil, err
		}
		dirs = append(dirs, found...)
	}
	store, err := experience.OpenStore(filepath.Join(cfg.dir, experienceDataDir))
	if err != nil {
		return nil, err
	}
	e := &experiences{store: store, sups: make(map[string]*experience.Supervisor, len(dirs))}
	defer func() {
		if err != nil {
			err = errors.Join(err, e.closeSupervisors())
		}
	}()
	loaded := make([]experience.Loaded, 0, len(dirs))
	dirOf := make(map[string]string, len(dirs))
	for _, dir := range dirs {
		sup, l, err := experience.StartSupervisor(cfg.runtime, dir, log)
		if err != nil {
			return nil, err
		}
		if first, ok := dirOf[l.ID]; ok {
			return nil, errors.Join(fmt.Errorf("experience %q is in both %s and %s", l.ID, first, dir), sup.Close())
		}
		dirOf[l.ID] = dir
		e.sups[l.ID] = sup
		loaded = append(loaded, l)
	}
	if err := store.ValidateInstalled(loaded); err != nil {
		return nil, err
	}
	if e.reg, err = experience.Register(loaded); err != nil {
		return nil, err
	}
	if err := store.SetInstalled(loaded); err != nil {
		return nil, err
	}
	return e, nil
}

// closeSupervisors stops every helper. It is for startup failures; once a Host owns the
// supervisors, closing the Host closes them.
func (e *experiences) closeSupervisors() error {
	var errs []error
	for _, id := range slices.Sorted(maps.Keys(e.sups)) {
		errs = append(errs, e.sups[id].Close())
	}
	return errors.Join(errs...)
}

// discoverArtifacts returns the immediate subdirectories of root that hold an experience.toml, as
// absolute paths in byte order of their names.
func discoverArtifacts(root string) ([]string, error) {
	root, err := filepath.Abs(root)
	if err != nil {
		return nil, fmt.Errorf("resolve -experiences: %w", err)
	}
	entries, err := os.ReadDir(root) // sorted by name
	if err != nil {
		return nil, fmt.Errorf("read -experiences: %w", err)
	}
	var dirs []string
	for _, entry := range entries {
		if !entry.IsDir() {
			continue
		}
		dir := filepath.Join(root, entry.Name())
		// Any manifest counts, a symlink too, so the runtime reports what is wrong with it.
		if _, err := os.Lstat(filepath.Join(dir, manifestFile)); errors.Is(err, fs.ErrNotExist) {
			continue
		} else if err != nil {
			return nil, err
		}
		dirs = append(dirs, dir)
	}
	return dirs, nil
}

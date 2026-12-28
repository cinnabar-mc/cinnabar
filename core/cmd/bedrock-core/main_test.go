package main

import (
	"bytes"
	"context"
	"errors"
	"flag"
	"io"
	"log"
	"log/slog"
	"os"
	"path/filepath"
	"runtime"
	"runtime/debug"
	"strings"
	"sync/atomic"
	"testing"
	"time"

	"github.com/hashimthearab/rust-mcbe/core/internal/testwait"

	"github.com/hashimthearab/rust-mcbe/core/authcache"
	"github.com/hashimthearab/rust-mcbe/core/internal/corelog"
	"github.com/hashimthearab/rust-mcbe/core/internal/redact"
	"github.com/hashimthearab/rust-mcbe/core/internal/streamnet"
	"github.com/hashimthearab/rust-mcbe/core/packcache"
	"github.com/hashimthearab/rust-mcbe/core/proxy"
	"github.com/sandertv/gophertunnel/minecraft"
	"github.com/sandertv/gophertunnel/minecraft/resource"
	"golang.org/x/oauth2"
)

func TestRunReportsOrderedStartupLifecycle(t *testing.T) {
	var stderr bytes.Buffer
	source := oauth2.StaticTokenSource(&oauth2.Token{AccessToken: "secret-token-sentinel"})
	err := run(
		context.Background(),
		[]string{"-socket-dir", "run", "-upstream", "zeqa.net:19132", "-auth-cache", filepath.Join(t.TempDir(), "token.json")},
		io.Discard,
		&stderr,
		func(context.Context, authcache.Config) (oauth2.TokenSource, error) {
			return source, nil
		},
		func(_ context.Context, cfg proxy.Config) error {
			if cfg.Logger == nil {
				t.Fatal("proxy logger is nil")
			}
			cfg.Logger.Info("listener ready; waiting for local Rust client", "socket_dir", cfg.SocketDir, "network", "tcp", "endpoint", "127.0.0.1:43123")
			cfg.Logger.Info("local client accepted", "socket_dir", cfg.SocketDir)
			cfg.Logger.Info("upstream connection starting", "target", redact.Private(cfg.Upstream), "authentication", "microsoft")
			cfg.Logger.Info("upstream connected", "target", redact.Private(cfg.Upstream), "authentication", "microsoft")
			return nil
		},
	)
	if err != nil {
		t.Fatalf("run() error = %v", err)
	}

	output := stderr.String()
	upstream := redact.Private("zeqa.net:19132").String()
	assertTextInOrder(t, output,
		"msg=\"core build\" process=game version=unknown commit=unknown",
		"msg=\"core starting\" process=game endpoint=run upstream="+upstream,
		"msg=\"authentication starting\" process=game mode=microsoft",
		"msg=\"authentication ready\" process=game mode=microsoft",
		"msg=\"listener ready; waiting for local Rust client\" process=game socket_dir=run network=tcp endpoint=127.0.0.1:43123",
		"msg=\"local client accepted\" process=game socket_dir=run",
		"msg=\"upstream connection starting\" process=game target="+upstream+" authentication=microsoft",
		"msg=\"upstream connected\" process=game target="+upstream+" authentication=microsoft",
	)
	if strings.Contains(output, "secret-token-sentinel") || strings.Contains(output, "token.json") || strings.Contains(output, "zeqa") {
		t.Fatalf("startup output exposed credential material, its cache path or the server:\n%s", output)
	}
}

func TestExecuteReportsFatalStartupError(t *testing.T) {
	var stderr bytes.Buffer
	wantErr := errors.New("listener bind failed after dialing 192.0.2.10:19132")
	exitCode := execute(
		context.Background(),
		[]string{"-socket-dir", "run", "-upstream", "localhost:19132"},
		io.Discard,
		&stderr,
		func(context.Context, authcache.Config) (oauth2.TokenSource, error) {
			t.Fatal("offline mode called auth source")
			return nil, nil
		},
		func(context.Context, proxy.Config) error { return wantErr },
	)
	if exitCode != 1 {
		t.Fatalf("execute() exit code = %d, want 1", exitCode)
	}
	assertTextInOrder(t, stderr.String(),
		"msg=\"core starting\" process=game endpoint=run upstream="+redact.Private("localhost:19132").String(),
		"msg=\"authentication ready\" process=game mode=offline",
		"level=ERROR msg=\"core failed\" process=game error=\"listener bind failed after dialing [redacted]\"",
	)
	if strings.Contains(stderr.String(), "localhost") || strings.Contains(stderr.String(), "192.0.2") {
		t.Fatalf("startup failure names the server:\n%s", stderr.String())
	}
}

// Invalid arguments are still reported through the root logger, labelled with the binary.
func TestExecuteReportsInvalidArgumentsThroughTheRootLogger(t *testing.T) {
	var stderr bytes.Buffer
	exitCode := execute(context.Background(), []string{"-xbox-presence"}, io.Discard, &stderr,
		func(context.Context, authcache.Config) (oauth2.TokenSource, error) {
			t.Fatal("invalid arguments called the auth source")
			return nil, nil
		},
		func(context.Context, proxy.Config) error {
			t.Fatal("invalid arguments started the proxy")
			return nil
		})
	if exitCode != 1 || !strings.Contains(stderr.String(), `level=ERROR msg="core failed" process=bedrock-core error="xbox-presence requires -control-status"`) {
		t.Fatalf("exit code = %d, output:\n%s", exitCode, stderr.String())
	}
}

// Each spawn mode labels its records, so cores sharing core.log stay distinguishable.
func TestProcessLabelNamesTheCoreMode(t *testing.T) {
	for _, test := range []struct {
		args []string
		want string
	}{
		{[]string{"-auth-events", "-auth-cache", "token.json"}, "auth-events"},
		{[]string{"-catalog-file", "catalog.json", "-auth-cache", "token.json"}, "catalog"},
		{[]string{"-socket-dir", "run", "-control-status", "-xbox-presence"}, "account"},
		{[]string{"-socket-dir", "run", "-control-status", "-upstream", "localhost:19132"}, "game"},
		{[]string{"-socket-dir", "run"}, "bedrock-core"},
	} {
		opts, err := parseFlags(test.args, io.Discard)
		if err != nil || opts.process() != test.want {
			t.Fatalf("parseFlags(%v).process() = %q, %v; want %q", test.args, opts.process(), err, test.want)
		}
	}
}

func TestLogLevelAndCrashOutputFlags(t *testing.T) {
	defaults, err := parseFlags(nil, io.Discard)
	if err != nil || defaults.logLevel != slog.LevelInfo || defaults.crashOutput != "" {
		t.Fatalf("defaults = level %v, crash output %q, %v", defaults.logLevel, defaults.crashOutput, err)
	}
	set, err := parseFlags([]string{"-log-level", "debug", "-crash-output", "core-crash.txt"}, io.Discard)
	if err != nil || set.logLevel != slog.LevelDebug || set.crashOutput != "core-crash.txt" {
		t.Fatalf("set = level %v, crash output %q, %v", set.logLevel, set.crashOutput, err)
	}
	if _, err := parseFlags([]string{"-log-level", "verbose"}, io.Discard); err == nil {
		t.Fatal("an unknown -log-level was accepted")
	}
}

// run hands the process-wide setup the same leveled, labelled logger the proxy receives.
func TestRunInstallsItsRootLogger(t *testing.T) {
	previous := installDiagnostics
	defer func() { installDiagnostics = previous }()
	var installed *slog.Logger
	var installedOptions options
	installDiagnostics = func(opts options, logger *slog.Logger) { installedOptions, installed = opts, logger }
	var stderr bytes.Buffer
	err := run(context.Background(),
		[]string{"-socket-dir", "run", "-upstream", "localhost:19132", "-log-level", "warn", "-crash-output", "core-crash.txt"},
		io.Discard, &stderr,
		func(context.Context, authcache.Config) (oauth2.TokenSource, error) { return nil, nil },
		func(_ context.Context, cfg proxy.Config) error {
			if cfg.Logger != installed {
				t.Fatal("the proxy logger is not the installed root logger")
			}
			cfg.Logger.Info("below the level")
			cfg.Logger.Warn("upstream slow")
			return nil
		})
	if err != nil || installedOptions.crashOutput != "core-crash.txt" {
		t.Fatalf("run = %v, installed crash output %q", err, installedOptions.crashOutput)
	}
	output := stderr.String()
	if strings.Contains(output, "core starting") || strings.Contains(output, "below the level") ||
		!strings.Contains(output, `level=WARN msg="upstream slow" process=game`) {
		t.Fatalf("records ignored -log-level warn:\n%s", output)
	}
}

// Installing makes library records share the root format and arms crash output where it can.
func TestInstallProcessDiagnosticsSetsTheDefaultAndCrashOutput(t *testing.T) {
	// Created first so their removal runs after the cleanup below releases the runtime's handle.
	crashPath := filepath.Join(t.TempDir(), "core-crash.txt")
	unopenable := filepath.Join(t.TempDir(), "private-missing-dir", "core-crash.txt")
	previous := slog.Default()
	t.Cleanup(func() {
		slog.SetDefault(previous)
		log.SetOutput(os.Stderr)
		log.SetFlags(log.LstdFlags)
		_ = debug.SetCrashOutput(nil, debug.CrashOptions{})
	})
	var logs bytes.Buffer
	logger := corelog.New(&logs, "game", slog.LevelInfo)
	installProcessDiagnostics(options{crashOutput: crashPath}, logger)
	slog.Info("library record", "hop", 1)
	if !strings.Contains(logs.String(), `level=INFO msg="library record" process=game hop=1`) {
		t.Fatalf("default logger did not use the root format:\n%s", logs.String())
	}
	if _, err := os.Stat(crashPath); err != nil {
		t.Fatalf("crash output not opened: %v", err)
	}
	installProcessDiagnostics(options{crashOutput: unopenable}, logger)
	if !strings.Contains(logs.String(), "crash output unavailable") || strings.Contains(logs.String(), "private-missing-dir") {
		t.Fatalf("unopenable crash output must warn without its path:\n%s", logs.String())
	}
}

func TestParseFlagsAuthCacheIsOptional(t *testing.T) {
	withoutAuth, err := parseFlags([]string{"-socket-dir", "run", "-upstream", "localhost:19132"}, io.Discard)
	if err != nil {
		t.Fatalf("parseFlags() without auth cache: %v", err)
	}
	if withoutAuth.authCache != "" {
		t.Fatalf("authCache = %q, want empty", withoutAuth.authCache)
	}

	withAuth, err := parseFlags([]string{"-socket-dir", "run", "-upstream", "zeqa.net:19132", "-auth-cache", ".local/auth/microsoft-token.json"}, io.Discard)
	if err != nil {
		t.Fatalf("parseFlags() with auth cache: %v", err)
	}
	if withAuth.authCache != ".local/auth/microsoft-token.json" {
		t.Fatalf("authCache = %q, want configured path", withAuth.authCache)
	}
}

func TestResourcePackCacheFlagsAreOptInAndBounded(t *testing.T) {
	disabled, err := parseFlags(nil, io.Discard)
	if err != nil {
		t.Fatalf("parse disabled flags: %v", err)
	}
	if disabled.resourcePackCacheDir != "" || disabled.resourcePackCacheQuota != packcache.DefaultQuota {
		t.Fatalf("disabled cache options = %#v", disabled)
	}
	enabled, err := parseFlags([]string{"-resource-pack-cache-dir", "packs"}, io.Discard)
	if err != nil {
		t.Fatalf("parse enabled flags: %v", err)
	}
	if enabled.resourcePackCacheDir != "packs" || enabled.resourcePackCacheQuota != packcache.DefaultQuota {
		t.Fatalf("enabled cache options = %#v", enabled)
	}
	for _, args := range [][]string{
		{"-resource-pack-cache-quota-bytes", "1"},
		{"-resource-pack-cache-dir", "packs", "-resource-pack-cache-quota-bytes", "0"},
	} {
		if _, err := parseFlags(args, io.Discard); err == nil {
			t.Fatalf("parseFlags(%v) succeeded", args)
		}
	}
}

// TestUpstreamClientCacheIsOptInAndReachesServe pins the default-off core
// flag and proves the parsed option reaches proxy.Serve configuration.
func TestUpstreamClientCacheIsOptInAndReachesServe(t *testing.T) {
	disabled, err := parseFlags(nil, io.Discard)
	if err != nil || disabled.upstreamClientCache {
		t.Fatalf("disabled upstream cache options = %#v, %v", disabled, err)
	}
	err = run(
		context.Background(),
		[]string{"-socket-dir", "run", "-upstream", "localhost:19132", "-upstream-client-cache"},
		io.Discard,
		io.Discard,
		func(context.Context, authcache.Config) (oauth2.TokenSource, error) { return nil, nil },
		func(_ context.Context, cfg proxy.Config) error {
			if !cfg.UpstreamClientCache {
				t.Fatal("serve received UpstreamClientCache=false with -upstream-client-cache set")
			}
			return errors.New("stop after config check")
		},
	)
	if err == nil || !strings.Contains(err.Error(), "stop after config check") {
		t.Fatalf("run() error = %v, want deterministic stop after config check", err)
	}
}

func TestControlStatusIsOptInAndOwnedByCoreRun(t *testing.T) {
	disabled, err := parseFlags(nil, io.Discard)
	if err != nil || disabled.controlStatus {
		t.Fatalf("disabled control options = %#v, %v", disabled, err)
	}
	dir := t.TempDir()
	err = run(
		context.Background(),
		[]string{"-socket-dir", dir, "-upstream", "localhost:19132", "-control-status"},
		io.Discard,
		io.Discard,
		func(context.Context, authcache.Config) (oauth2.TokenSource, error) { return nil, nil },
		func(_ context.Context, cfg proxy.Config) error {
			if cfg.ResourcePackAdmissionUpdate == nil {
				t.Fatal("proxy did not receive latest-status callback")
			}
			if _, _, resolveErr := streamnet.ResolveControl(dir); resolveErr != nil {
				t.Fatalf("control endpoint was not available during Serve: %v", resolveErr)
			}
			return nil
		},
	)
	if err != nil {
		t.Fatalf("run() = %v", err)
	}
	if _, _, err := streamnet.ResolveControl(dir); err == nil {
		t.Fatal("control endpoint remained after core shutdown")
	}
}

func TestRunOwnsAndClosesResourcePackCacheOnServeFailure(t *testing.T) {
	root := "private-cache-root-sentinel"
	wantErr := errors.New("serve failed")
	cache := new(closingResourcePackCacheStub)
	err := runWithResourcePackCacheFactory(context.Background(), []string{
		"-socket-dir", "run", "-upstream", "localhost:19132", "-resource-pack-cache-dir", root,
	}, io.Discard, io.Discard,
		func(context.Context, authcache.Config) (oauth2.TokenSource, error) { return nil, nil },
		func(_ context.Context, cfg proxy.Config) error {
			if cfg.ResourcePackCache == nil || cfg.ResourcePackAdmission == nil {
				t.Fatal("proxy did not receive cache interface and admission callback")
			}
			return wantErr
		},
		func(gotRoot string, _ ...packcache.Option) (ownedResourcePackCache, error) {
			if gotRoot != root {
				t.Fatalf("cache root = %q", gotRoot)
			}
			return cache, nil
		})
	if !errors.Is(err, wantErr) {
		t.Fatalf("run() error = %v, want serve failure", err)
	}
	if !cache.closed {
		t.Fatal("cache was not closed after Serve failure")
	}
}

type closingResourcePackCacheStub struct {
	ownedResourcePackCache
	closed bool
}

func (cache *closingResourcePackCacheStub) Close() error {
	cache.closed = true
	return nil
}

func TestRunUnavailableResourcePackCacheStillStartsProxy(t *testing.T) {
	for _, cacheErr := range []error{packcache.ErrInUse, errors.New("private-cache-permission-detail")} {
		t.Run(cacheErr.Error(), func(t *testing.T) {
			var logs strings.Builder
			serveCalls := 0
			err := runWithResourcePackCacheFactory(context.Background(), []string{
				"-socket-dir", "run", "-upstream", "localhost:19132", "-resource-pack-cache-dir", "cache",
			}, io.Discard, &logs,
				func(context.Context, authcache.Config) (oauth2.TokenSource, error) { return nil, nil },
				func(_ context.Context, cfg proxy.Config) error {
					serveCalls++
					if _, err := cfg.ResourcePackCache.Load(context.Background(), minecraft.ResourcePackCacheKey{}); err == nil {
						t.Fatal("Load through an unavailable cache succeeded")
					}
					return nil
				},
				func(string, ...packcache.Option) (ownedResourcePackCache, error) {
					return nil, cacheErr
				})
			if err != nil || serveCalls != 1 {
				t.Fatalf("run = %v, serve calls = %d; want one uncached session", err, serveCalls)
			}
			if !strings.Contains(logs.String(), "continuing without persistent cache") || strings.Contains(logs.String(), cacheErr.Error()) {
				t.Fatal("cache fallback must be visible without exposing the underlying error")
			}
			if errors.Is(cacheErr, packcache.ErrInUse) != strings.Contains(logs.String(), "reason=in_use") {
				t.Fatal("a busy cache must be reported as in_use, and only a busy cache")
			}
		})
	}
}

// TestRunResourcePackCacheRecoversWhenTheRootFrees keeps the persistent cache usable after the
// previous client's core, which held its lease at startup, exits.
func TestRunResourcePackCacheRecoversWhenTheRootFrees(t *testing.T) {
	var logs strings.Builder
	cache := &recoveredResourcePackCacheStub{pack: new(resource.Pack)}
	opens := 0
	err := runWithResourcePackCacheFactory(context.Background(), []string{
		"-socket-dir", "run", "-upstream", "localhost:19132", "-resource-pack-cache-dir", "cache",
	}, io.Discard, &logs,
		func(context.Context, authcache.Config) (oauth2.TokenSource, error) { return nil, nil },
		func(_ context.Context, cfg proxy.Config) error {
			key := minecraft.ResourcePackCacheKey{}
			if _, err := cfg.ResourcePackCache.Load(context.Background(), key); !errors.Is(err, packcache.ErrInUse) {
				t.Fatalf("Load while the root is held = %v, want ErrInUse", err)
			}
			opens = 2 // the previous core exits: later opens succeed
			if got, err := cfg.ResourcePackCache.Load(context.Background(), key); err != nil || got != cache.pack {
				t.Fatalf("Load after the root freed = %v, %v; want the cached pack", got, err)
			}
			return nil
		},
		func(string, ...packcache.Option) (ownedResourcePackCache, error) {
			if opens == 0 {
				return nil, packcache.ErrInUse
			}
			return cache, nil
		})
	if err != nil {
		t.Fatalf("run = %v", err)
	}
	if !cache.closed {
		t.Fatal("recovered cache was not closed on exit")
	}
	if !strings.Contains(logs.String(), "reason=in_use") || !strings.Contains(logs.String(), "resource pack cache available") {
		t.Fatalf("logs = %q; want the busy warning and a recovery line", logs.String())
	}
}

// TestRunLogsWhenARetryAfterABusyStartDisablesTheResourcePackCache tells a core that stopped
// retrying apart from one that still waits for the lease.
func TestRunLogsWhenARetryAfterABusyStartDisablesTheResourcePackCache(t *testing.T) {
	var logs strings.Builder
	openErr := packcache.ErrInUse
	err := runWithResourcePackCacheFactory(context.Background(), []string{
		"-socket-dir", "run", "-upstream", "localhost:19132", "-resource-pack-cache-dir", "cache",
	}, io.Discard, &logs,
		func(context.Context, authcache.Config) (oauth2.TokenSource, error) { return nil, nil },
		func(_ context.Context, cfg proxy.Config) error {
			openErr = errors.New("private-evict-detail") // the lease frees, but opening fails
			for range 3 {
				if _, err := cfg.ResourcePackCache.Load(context.Background(), minecraft.ResourcePackCacheKey{}); err == nil {
					t.Fatal("Load through an unavailable cache succeeded")
				}
			}
			return nil
		},
		func(string, ...packcache.Option) (ownedResourcePackCache, error) { return nil, openErr })
	if err != nil {
		t.Fatalf("run = %v", err)
	}
	if strings.Count(logs.String(), "reason=in_use") != 1 || strings.Count(logs.String(), "reason=error") != 1 {
		t.Fatalf("logs = %q; want one busy warning and one error warning", logs.String())
	}
	if strings.Contains(logs.String(), "private-evict-detail") {
		t.Fatal("the underlying open error was logged")
	}
}

type recoveredResourcePackCacheStub struct {
	ownedResourcePackCache
	pack   *resource.Pack
	closed bool
}

func (cache *recoveredResourcePackCacheStub) Load(context.Context, minecraft.ResourcePackCacheKey) (*resource.Pack, error) {
	return cache.pack, nil
}

func (cache *recoveredResourcePackCacheStub) Close() error {
	cache.closed = true
	return nil
}

func TestRunLayersInstalledPacksOverAnyPersistentCache(t *testing.T) {
	for name, cacheErr := range map[string]error{"cached": nil, "uncached": packcache.ErrInUse} {
		t.Run(name, func(t *testing.T) {
			serveCalls := 0
			err := runWithResourcePackCacheFactory(context.Background(), []string{
				"-socket-dir", "run", "-upstream", "localhost:19132",
				"-resource-pack-cache-dir", "cache", "-installed-resource-pack-dir", "installed",
			}, io.Discard, io.Discard,
				func(context.Context, authcache.Config) (oauth2.TokenSource, error) { return nil, nil },
				func(_ context.Context, cfg proxy.Config) error {
					serveCalls++
					if _, ok := cfg.ResourcePackCache.(*packcache.Installed); !ok {
						t.Fatalf("proxy cache = %T, want installed packs layered over it", cfg.ResourcePackCache)
					}
					return nil
				},
				func(string, ...packcache.Option) (ownedResourcePackCache, error) {
					if cacheErr != nil {
						return nil, cacheErr
					}
					return new(closingResourcePackCacheStub), nil
				})
			if err != nil || serveCalls != 1 {
				t.Fatalf("run = %v, serve calls = %d; want one session", err, serveCalls)
			}
		})
	}
}

func TestRunAuthFailureDoesNotStartProxy(t *testing.T) {
	wantErr := errors.New("auth failed")
	serveCalls := 0
	sourceCalls := 0
	stdout := &strings.Builder{}
	err := run(
		context.Background(),
		[]string{"-socket-dir", "run", "-upstream", "zeqa.net:19132", "-auth-cache", "token.json"},
		stdout,
		io.Discard,
		func(_ context.Context, cfg authcache.Config) (oauth2.TokenSource, error) {
			sourceCalls++
			if cfg.Path != "token.json" {
				t.Fatalf("auth cache path = %q, want token.json", cfg.Path)
			}
			if cfg.Writer != stdout {
				t.Fatal("auth cache writer is not command stdout")
			}
			return nil, wantErr
		},
		func(context.Context, proxy.Config) error {
			serveCalls++
			return nil
		},
	)
	if !errors.Is(err, wantErr) {
		t.Fatalf("run() error = %v, want auth failure", err)
	}
	if sourceCalls != 1 {
		t.Fatalf("source calls = %d, want 1", sourceCalls)
	}
	if serveCalls != 0 {
		t.Fatalf("serve calls = %d, want 0", serveCalls)
	}
}

func TestRunAuthenticatedPassesTheAccountToProxy(t *testing.T) {
	source := oauth2.StaticTokenSource(&oauth2.Token{AccessToken: "sentinel"})
	serveCalls := 0
	err := run(
		context.Background(),
		[]string{"-socket-dir", "run", "-upstream", "zeqa.net:19132", "-auth-cache", filepath.Join(t.TempDir(), "token.json")},
		io.Discard,
		io.Discard,
		func(context.Context, authcache.Config) (oauth2.TokenSource, error) {
			return source, nil
		},
		func(_ context.Context, cfg proxy.Config) error {
			serveCalls++
			if cfg.Account == nil {
				t.Fatal("proxy account was not configured")
			}
			token, err := cfg.Account.Token()
			if err != nil {
				t.Fatalf("wrapped source Token: %v", err)
			}
			if token == nil || token.AccessToken != "sentinel" {
				t.Fatal("wrapped source did not delegate the configured token")
			}
			return nil
		},
	)
	if err != nil {
		t.Fatalf("run() error = %v", err)
	}
	if serveCalls != 1 {
		t.Fatalf("serve calls = %d, want 1", serveCalls)
	}
}

func TestRunAuthenticatedWrapsPersistentDerivedSource(t *testing.T) {
	cachePath := filepath.Join(t.TempDir(), "microsoft-token.json")
	source := oauth2.StaticTokenSource(&oauth2.Token{
		AccessToken: "sentinel-access", RefreshToken: "sentinel-refresh", Expiry: time.Now().Add(time.Hour),
	})
	err := run(
		context.Background(),
		[]string{"-auth-cache", cachePath, "-socket-dir", t.TempDir(), "-upstream", "example.test:19132"},
		io.Discard,
		io.Discard,
		func(context.Context, authcache.Config) (oauth2.TokenSource, error) { return source, nil },
		func(_ context.Context, cfg proxy.Config) error {
			if cfg.Account == nil {
				t.Fatal("authenticated proxy has no account to persist derived join authentication")
			}
			return nil
		},
	)
	if err != nil {
		t.Fatal(err)
	}
}

func TestAuthEventsRequiresCacheAndIsMutuallyExclusive(t *testing.T) {
	for _, args := range [][]string{
		{"-auth-events"},
		{"-auth-events", "-auth-cache", "token.json", "-upstream", "example.test:19132"},
		{"-auth-events", "-auth-cache", "token.json", "-catalog-file", "catalog.json"},
		{"-ownership", "-auth-cache", "token.json"},
		{"-web-sign-in", "-auth-cache", "token.json"},
		{"-auth-events", "-ownership", "-web-sign-in", "-auth-cache", "token.json"},
		{"-auth-events", "-web-sign-in", "-auth-cache", "token.json"},
		{"-auth-events", "-auth-cache", "token.json", "-ownership-sign-in"},
		{"-auth-events", "-auth-cache", "token.json", "-ownership-client-id", "id"},
	} {
		err := run(context.Background(), args, io.Discard, io.Discard,
			func(context.Context, authcache.Config) (oauth2.TokenSource, error) {
				t.Fatal("normal auth source called in auth-events mode")
				return nil, nil
			},
			func(context.Context, proxy.Config) error {
				t.Fatal("proxy called in auth-events mode")
				return nil
			})
		if err == nil {
			t.Fatalf("run(%v) succeeded", args)
		}
	}
}

// Without a client ID the ownership helper reports unverifiable instead of calling any service.
func TestOwnershipWithoutClientIDIsUnverifiable(t *testing.T) {
	var output bytes.Buffer
	err := run(context.Background(), []string{"-auth-events", "-ownership", "-auth-cache", filepath.Join(t.TempDir(), "license.json")}, &output, io.Discard,
		func(context.Context, authcache.Config) (oauth2.TokenSource, error) {
			t.Fatal("playing-account source called in ownership mode")
			return nil, nil
		}, nil)
	if err != nil {
		t.Fatal(err)
	}
	if !strings.Contains(output.String(), `"result":"unverifiable"`) {
		t.Fatalf("ownership output = %s", output.String())
	}
}

// Only the sign-in helpers, whose stdin is null or carries an answer, skip the stdin-EOF shutdown trigger.
func TestOnlyNullStdinHelpersIgnoreStdin(t *testing.T) {
	for _, args := range [][]string{
		{"-auth-events", "-auth-cache", "token.json"},
		{"-auth-events", "-web-sign-in", "-auth-cache", "token.json"},
		{"-auth-events", "-ownership", "-auth-cache", "license.json"},
	} {
		if bindsStdin(args) {
			t.Fatalf("bindsStdin(%v) = true", args)
		}
	}
	for _, args := range [][]string{
		{"-catalog-file", "catalog.json", "-auth-cache", "token.json"},
		{"-socket-dir", "run", "-control-status"},
	} {
		if !bindsStdin(args) {
			t.Fatalf("bindsStdin(%v) = false", args)
		}
	}
}

func TestRunOfflineSkipsAuthSource(t *testing.T) {
	serveCalls := 0
	err := run(
		context.Background(),
		[]string{"-socket-dir", "run", "-upstream", "localhost:19132"},
		io.Discard,
		io.Discard,
		func(context.Context, authcache.Config) (oauth2.TokenSource, error) {
			t.Fatal("offline mode called auth source")
			return nil, nil
		},
		func(_ context.Context, cfg proxy.Config) error {
			serveCalls++
			if cfg.Account != nil {
				t.Fatal("offline proxy account is non-nil")
			}
			return nil
		},
	)
	if err != nil {
		t.Fatalf("run() error = %v", err)
	}
	if serveCalls != 1 {
		t.Fatalf("serve calls = %d, want 1", serveCalls)
	}
}

func TestRunHelpReturnsSuccessWithoutStartingProxy(t *testing.T) {
	serveCalls := 0
	err := run(
		context.Background(),
		[]string{"-h"},
		io.Discard,
		io.Discard,
		func(context.Context, authcache.Config) (oauth2.TokenSource, error) {
			t.Fatal("help called auth source")
			return nil, nil
		},
		func(context.Context, proxy.Config) error {
			serveCalls++
			return nil
		},
	)
	if err != nil {
		t.Fatalf("run(-h) error = %v, want nil", err)
	}
	if serveCalls != 0 {
		t.Fatalf("serve calls = %d, want 0", serveCalls)
	}

	err = run(
		context.Background(),
		[]string{"-definitely-not-a-flag"},
		io.Discard,
		io.Discard,
		func(context.Context, authcache.Config) (oauth2.TokenSource, error) {
			t.Fatal("parse error called auth source")
			return nil, nil
		},
		func(context.Context, proxy.Config) error {
			t.Fatal("parse error started proxy")
			return nil
		},
	)
	if err == nil {
		t.Fatal("run(invalid flag) error = nil, want parse failure")
	}
}

func TestHelpDocumentsAuthCache(t *testing.T) {
	help := &strings.Builder{}
	_, err := parseFlags([]string{"-h"}, help)
	if !errors.Is(err, flag.ErrHelp) {
		t.Fatalf("parseFlags(-h) error = %v, want flag.ErrHelp", err)
	}
	for _, documented := range []string{"-auth-cache", "-log-level", "-crash-output"} {
		if !strings.Contains(help.String(), documented) {
			t.Fatalf("help text does not document %s:\n%s", documented, help.String())
		}
	}
}

func assertTextInOrder(t *testing.T, text string, parts ...string) {
	t.Helper()
	position := 0
	for _, part := range parts {
		next := strings.Index(text[position:], part)
		if next < 0 {
			t.Fatalf("output missing %q after byte %d:\n%s", part, position, text)
		}
		position += next + len(part)
	}
}

// Runtime limits apply by default and never override an explicit environment choice.
func TestConfigureRuntimeRespectsEnvironmentOverrides(t *testing.T) {
	procs, limit := runtime.GOMAXPROCS(0), debug.SetMemoryLimit(-1)
	t.Cleanup(func() {
		runtime.GOMAXPROCS(procs)
		debug.SetMemoryLimit(limit)
	})
	configureRuntime(func(string) string { return "" })
	if got, want := runtime.GOMAXPROCS(0), min(coreMaxProcs, runtime.NumCPU()); got != want {
		t.Fatalf("GOMAXPROCS = %d, want %d", got, want)
	}
	if got := debug.SetMemoryLimit(-1); got != coreMemoryLimit {
		t.Fatalf("memory limit = %d, want %d", got, coreMemoryLimit)
	}
	runtime.GOMAXPROCS(procs)
	debug.SetMemoryLimit(limit)
	configureRuntime(func(string) string { return "set" })
	if runtime.GOMAXPROCS(0) != procs || debug.SetMemoryLimit(-1) != limit {
		t.Fatal("explicit GOMAXPROCS/GOMEMLIMIT were overridden")
	}
}

func TestMain(m *testing.M) {
	startVerifierPreload = func(context.Context, *slog.Logger) func() { return func() {} }
	keepAccountFresh = func(*authcache.Account, context.Context) {}
	installDiagnostics = func(options, *slog.Logger) {}
	os.Exit(m.Run())
}

// The account-independent verifier warms at core start even with nobody signed in.
func TestRunPreloadsVerifierSignedOut(t *testing.T) {
	previous := startVerifierPreload
	defer func() { startVerifierPreload = previous }()
	var started, stopped int
	startVerifierPreload = func(context.Context, *slog.Logger) func() {
		started++
		return func() { stopped++ }
	}
	err := run(context.Background(), []string{"-socket-dir", "run", "-upstream", "localhost:19132"}, io.Discard, io.Discard,
		func(context.Context, authcache.Config) (oauth2.TokenSource, error) {
			t.Fatal("signed-out core called the auth source")
			return nil, nil
		},
		func(context.Context, proxy.Config) error {
			if started != 1 {
				t.Fatal("proxy started before the verifier preload")
			}
			return nil
		})
	if err != nil || started != 1 || stopped != 1 {
		t.Fatalf("run err=%v preload started=%d stopped=%d", err, started, stopped)
	}
}

// A signed-in core refreshes its service token for as long as the account is live.
func TestRunSignedInKeepsTheAccountFresh(t *testing.T) {
	previous := keepAccountFresh
	defer func() { keepAccountFresh = previous }()
	refreshing := make(chan *authcache.Account, 1)
	keepAccountFresh = func(account *authcache.Account, ctx context.Context) {
		refreshing <- account
		for !account.Closed() && ctx.Err() == nil {
			testwait.Idle()
		}
	}
	source := oauth2.StaticTokenSource(&oauth2.Token{AccessToken: "sentinel"})
	err := run(context.Background(), []string{"-socket-dir", "run", "-upstream", "zeqa.net:19132", "-auth-cache", filepath.Join(t.TempDir(), "token.json")}, io.Discard, io.Discard,
		func(context.Context, authcache.Config) (oauth2.TokenSource, error) { return source, nil },
		func(_ context.Context, cfg proxy.Config) error {
			if account := <-refreshing; account != cfg.Account {
				t.Fatal("refresher serves a different account than the proxy")
			}
			return nil
		})
	if err != nil {
		t.Fatal(err)
	}
}

// A trust file without the control endpoint would silently skip the question, so it is refused.
func TestServerTrustFileRequiresControlStatus(t *testing.T) {
	if _, err := parseFlags([]string{"-server-trust-file", "trust.json"}, io.Discard); err == nil {
		t.Fatal("server-trust-file without control-status was accepted")
	}
	opts, err := parseFlags([]string{"-control-status", "-server-trust-file", "trust.json"}, io.Discard)
	if err != nil || opts.serverTrustFile != "trust.json" {
		t.Fatalf("parseFlags = %+v, %v", opts.serverTrustFile, err)
	}
}

// Signing in another account must not mint a second device for the same install.
func TestRunKeepsOneDeviceAcrossAuthCaches(t *testing.T) {
	install := t.TempDir()
	deviceFile := filepath.Join(install, "auth", "device.json")
	if err := os.MkdirAll(filepath.Join(install, "auth", "account-manager"), 0o700); err != nil {
		t.Fatal(err)
	}
	var ids []string
	for _, authCache := range []string{
		filepath.Join(install, "auth", "microsoft-token.json"),
		filepath.Join(install, "auth", "account-manager", "pending-token.json"),
	} {
		err := run(context.Background(),
			[]string{"-socket-dir", t.TempDir(), "-upstream", "example.test:19132", "-auth-cache", authCache, "-device-file", deviceFile},
			io.Discard, io.Discard,
			func(context.Context, authcache.Config) (oauth2.TokenSource, error) {
				return oauth2.StaticTokenSource(&oauth2.Token{AccessToken: "sentinel"}), nil
			},
			func(_ context.Context, cfg proxy.Config) error {
				ids = append(ids, string(cfg.Device.ID))
				return nil
			},
		)
		if err != nil {
			t.Fatalf("run(%s) error = %v", authCache, err)
		}
	}
	if ids[0] == "" || ids[0] != ids[1] {
		t.Fatalf("device IDs = %q, want one persisted ID", ids)
	}
	if _, err := os.Stat(filepath.Join(install, "auth", "account-manager", "device.json")); !errors.Is(err, os.ErrNotExist) {
		t.Fatalf("pending account wrote its own device profile: %v", err)
	}
}

type tokenFunc func() (*oauth2.Token, error)

func (f tokenFunc) Token() (*oauth2.Token, error) { return f() }

func TestRunStartsOfflineWithAnExpiredSignInAndRecovers(t *testing.T) {
	path := filepath.Join(t.TempDir(), "token.json")
	expired := &oauth2.Token{AccessToken: "old", RefreshToken: "saved", Expiry: time.Now().Add(-time.Hour)}
	if _, err := authcache.Source(context.Background(), authcache.Config{
		Path:    path,
		Request: func(context.Context, io.Writer) (*oauth2.Token, error) { return expired, nil },
	}); err != nil {
		t.Fatal(err)
	}
	var online atomic.Bool
	served := false
	err := run(
		context.Background(),
		[]string{"-socket-dir", t.TempDir(), "-upstream", "example.test:19132", "-auth-cache", path},
		io.Discard, io.Discard,
		func(ctx context.Context, config authcache.Config) (oauth2.TokenSource, error) {
			config.Request = func(context.Context, io.Writer) (*oauth2.Token, error) {
				t.Error("an offline start requested a new sign-in")
				return nil, errors.New("offline")
			}
			config.Refresh = func(*oauth2.Token, io.Writer) oauth2.TokenSource {
				return tokenFunc(func() (*oauth2.Token, error) {
					if !online.Load() {
						return nil, errors.New("offline")
					}
					return &oauth2.Token{AccessToken: "new", RefreshToken: "saved", Expiry: time.Now().Add(time.Hour)}, nil
				})
			}
			return authcache.Source(ctx, config)
		},
		func(_ context.Context, cfg proxy.Config) error {
			served = true
			online.Store(true)
			if token, err := cfg.Account.Token(); err != nil || token.AccessToken != "new" {
				t.Errorf("Token() once online = %v, %v; want the refreshed sign-in", token, err)
			}
			return nil
		},
	)
	if err != nil || !served {
		t.Fatalf("run() = %v, served %v; want a core that starts offline", err, served)
	}
}

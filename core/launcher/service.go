// Package launcher implements the control-channel launcher services: catalog
// listings, upstream selection, and sign-out.
package launcher

import (
	"context"
	"errors"
	"fmt"
	"io"
	"log/slog"
	"net"
	"os"
	"strconv"
	"strings"
	"sync"
	"sync/atomic"
	"time"

	"github.com/google/uuid"
	"github.com/hashimthearab/rust-mcbe/core/authcache"
	"github.com/hashimthearab/rust-mcbe/core/authflow"
	"github.com/hashimthearab/rust-mcbe/core/catalog"
	"github.com/hashimthearab/rust-mcbe/core/cinnabarapi"
	"github.com/hashimthearab/rust-mcbe/core/control"
	"github.com/hashimthearab/rust-mcbe/core/internal/bridgecontract"
	"github.com/hashimthearab/rust-mcbe/core/internal/redact"
	"github.com/hashimthearab/rust-mcbe/core/lanworlds"
	"github.com/hashimthearab/rust-mcbe/core/proxy"
	"github.com/hashimthearab/rust-mcbe/core/xboxpresence"
	"github.com/sandertv/gophertunnel/minecraft/realms"
	"github.com/sandertv/gophertunnel/minecraft/service/gatherings"
	"golang.org/x/oauth2"
)

// Config wires a Service. A nil Account means the core runs without one.
type Config struct {
	Account    *authcache.Account // shared per-account runtime; sign-out closes it
	AuthCache  string             // token cache path; sign-out deletes it and its derived cache
	Store      *control.Store
	Selector   *proxy.UpstreamSelector
	Transfers  *proxy.TransferState
	ArtworkDir string // rendered persona art; empty skips it
	CacheFile  string // last good catalog; empty keeps it in memory only
	Logger     *slog.Logger
	Language   string // active UI locale used by messaging

	// Injectable for tests; nil selects the real implementation.
	RealmMembership func(context.Context, *authcache.Account, string, bool) (catalog.Realm, error)
	Realms          func(context.Context, *authcache.Account) ([]catalog.Realm, error)
	LeaveRealm      func(context.Context, *authcache.Account, int) error
	Friends         func(context.Context, *authcache.Account) ([]catalog.Friend, error)
	People          func(context.Context, *authcache.Account) ([]catalog.Person, error)
	Gamertag        func(context.Context, *authcache.Account) (string, error)
	AccountXUID     func(context.Context, *authcache.Account) string
	Remove          func(path string) error

	Featured                  func(context.Context, *authcache.Account) ([]catalog.FeaturedServer, error) // rows beside an error are a partial result
	ExperienceCounts          func(context.Context, *authcache.Account) ([]gatherings.ExperiencePlayerCount, error)
	Profile                   func(context.Context, *authcache.Account) (catalog.Profile, error)
	ProfileFeaturedScreenshot func(context.Context, *authcache.Account, string) (catalog.Image, error)
	ProfileAvatar             func(context.Context, *authcache.Account, string, string) (catalog.Image, error)
	Ping                      func(ctx context.Context, addresses []string) []catalog.PingResult
	Home                      func(ctx context.Context, src *authcache.Account, session *catalog.MessagingSession, artworkDir string) (catalog.Home, error)
	Report                    func(ctx context.Context, src *authcache.Account, session *catalog.MessagingSession, event catalog.MessageEvent) error
	JoinGathering             func(context.Context, *authcache.Account, uuid.UUID) (*gatherings.Address, error)
}

// Service is the launcher backend behind the control plane's account, catalog and screen methods.
type Service struct {
	cfg       Config
	logger    *slog.Logger
	presence  *xboxpresence.Worker
	cinnabar  *cinnabarapi.Client
	signedOut atomic.Bool
	messaging *catalog.MessagingSession

	mu           sync.Mutex
	snap         snapshot
	flights      [2]*flight
	attempted    [2]time.Time
	profileLogMu sync.Mutex
	profileLogs  map[string]time.Time
	profileArt   string     // current avatar that pruning must keep
	disk         sync.Mutex // orders cache rewrites
}

// New returns a Service; it fills unset injectables with the real implementations.
func New(cfg Config) *Service {
	if cfg.RealmMembership == nil {
		cfg.RealmMembership = catalog.RealmMembership
	}
	if cfg.Realms == nil {
		cfg.Realms = catalog.Realms
	}
	if cfg.LeaveRealm == nil {
		cfg.LeaveRealm = catalog.LeaveRealm
	}
	if cfg.Friends == nil {
		cfg.Friends = catalog.Friends
	}
	if cfg.People == nil {
		cfg.People = catalog.People
	}
	if cfg.Gamertag == nil {
		cfg.Gamertag = catalog.Gamertag
	}
	if cfg.AccountXUID == nil {
		cfg.AccountXUID = func(ctx context.Context, src *authcache.Account) string {
			return src.XUID(ctx)
		}
	}
	if cfg.Remove == nil {
		cfg.Remove = os.Remove
	}
	if cfg.Featured == nil {
		cfg.Featured = catalog.FeaturedServers
	}
	if cfg.ExperienceCounts == nil {
		cfg.ExperienceCounts = new(catalog.ExperienceCounts).Counts
	}
	if cfg.Profile == nil {
		cfg.Profile = catalog.AccountProfile
	}
	if cfg.ProfileFeaturedScreenshot == nil {
		cfg.ProfileFeaturedScreenshot = catalog.ProfileFeaturedScreenshot
	}
	if cfg.ProfileAvatar == nil {
		cfg.ProfileAvatar = catalog.ProfileAvatar
	}
	if cfg.Ping == nil {
		cfg.Ping = catalog.PingServers
	}
	if cfg.Home == nil {
		cfg.Home = catalog.HomeFeed
	}
	if cfg.Report == nil {
		cfg.Report = catalog.ReportMessageEvent
	}
	if cfg.JoinGathering == nil {
		cfg.JoinGathering = catalog.JoinGathering
	}
	s := &Service{cfg: cfg, logger: cfg.Logger, messaging: catalog.NewMessagingSession(cfg.Language)}
	if s.logger == nil {
		s.logger = slog.New(slog.DiscardHandler)
	}
	s.load()
	return s
}

func (s *Service) source() (*authcache.Account, error) {
	if s.cfg.Account == nil || s.signedOut.Load() || s.cfg.Account.Closed() {
		return nil, control.ErrSignedOut
	}
	return s.cfg.Account, nil
}

// Realms lists the account's Realms.
func (s *Service) Realms(ctx context.Context) ([]catalog.Realm, error) {
	src, err := s.source()
	if err != nil {
		return nil, err
	}
	return s.cfg.Realms(ctx, src)
}

// Friends lists joinable friend worlds.
func (s *Service) Friends(ctx context.Context) ([]catalog.Friend, error) {
	src, err := s.source()
	if err != nil {
		return nil, err
	}
	return s.cfg.Friends(ctx, src)
}

// FeaturedServers lists the featured servers from the last good fetch.
func (s *Service) FeaturedServers(ctx context.Context) ([]catalog.FeaturedServer, error) {
	return cached(ctx, s, featuredFeed)
}

// FeaturedServersWithCounts adds live populations while experience details are visible.
func (s *Service) FeaturedServersWithCounts(ctx context.Context) ([]catalog.FeaturedServer, error) {
	servers, err := s.FeaturedServers(ctx)
	if err != nil || !hasExperiences(servers) {
		return servers, err
	}
	src, err := s.source()
	if err != nil {
		return nil, err
	}
	counts, countErr := s.cfg.ExperienceCounts(ctx, src)
	if countErr != nil {
		s.logger.Warn("experience counts unavailable", "error", redact.Error(countErr))
	}
	if _, err := s.source(); err != nil {
		return nil, err
	}
	return withExperienceCounts(servers, counts), nil
}

// Home returns the start screen's service data from the last good fetch.
func (s *Service) Home(ctx context.Context) (catalog.Home, error) {
	return cached(ctx, s, homeFeed)
}

// ReportMessage posts one messaging report for the signed-in session.
func (s *Service) ReportMessage(ctx context.Context, event catalog.MessageEvent) error {
	src, err := s.source()
	if err != nil {
		return err
	}
	return s.cfg.Report(ctx, src, s.messaging, event)
}

// Ping pings servers for their player counts and round trip; it needs no account.
func (s *Service) Ping(ctx context.Context, addresses []string) []catalog.PingResult {
	return s.cfg.Ping(ctx, addresses)
}

// Connect selects the upstream for the next client connection and drops any pending transfer.
func (s *Service) Connect(ctx context.Context, kind, value string) error {
	target, err := s.Target(ctx, kind, value)
	if err != nil {
		return err
	}
	if s.cfg.Selector != nil {
		s.cfg.Selector.Set(target)
	}
	s.clearTransfer()
	return nil
}

// SessionTarget returns the proxy target for one session's explicit Connect and, like Connect, drops
// any pending transfer; it leaves the shared selection alone. A cancelled resolution changes nothing.
func (s *Service) SessionTarget(ctx context.Context, kind, value string) (string, error) {
	target, err := s.Target(ctx, kind, value)
	if err == nil {
		err = ctx.Err()
	}
	if err != nil {
		return "", err
	}
	s.clearTransfer()
	return target, nil
}

func (s *Service) clearTransfer() {
	if s.cfg.Transfers != nil {
		s.cfg.Transfers.Clear()
	}
	if s.cfg.Store != nil {
		s.cfg.Store.ClearTransfer()
	}
}

// Target returns the proxy target for a connect.v1 target without selecting it. A gathering is
// joined now, so its server assignment is fresh.
func (s *Service) Target(ctx context.Context, kind, value string) (string, error) {
	target, err := upstreamTarget(kind, value)
	if err != nil {
		return "", err
	}
	if kind != control.TargetServer && kind != control.TargetLAN {
		account, err := s.source()
		if err != nil {
			return "", err
		}
		if kind == control.TargetGathering {
			if target, err = s.joinGathering(ctx, account, uuid.MustParse(target)); err != nil {
				return "", err
			}
		}
	}
	return target, nil
}

// upstreamTarget maps a connect.v1 target to the proxy's target syntax.
func upstreamTarget(kind, value string) (string, error) {
	value = strings.TrimSpace(value)
	switch kind {
	case control.TargetServer:
		if proxy.IsNetherNetTarget(value) {
			return value, nil
		}
		host, port, err := net.SplitHostPort(value)
		number, portErr := strconv.ParseUint(port, 10, 16)
		if err != nil || portErr != nil || number == 0 || host == "" || strings.ContainsAny(host, " \t/\\") {
			return "", control.ErrInvalidTarget
		}
		return net.JoinHostPort(host, port), nil
	case control.TargetRealm:
		if id, err := strconv.ParseUint(value, 10, 31); err != nil || id == 0 {
			return "", control.ErrInvalidTarget
		}
		return bridgecontract.RealmTargetPrefix + value, nil
	case control.TargetFriend:
		if _, err := strconv.ParseUint(value, 10, 64); err != nil {
			return "", control.ErrInvalidTarget
		}
		return bridgecontract.FriendTargetPrefix + value, nil
	case control.TargetLAN:
		if _, ok := lanworlds.ParseTarget(value); !ok {
			return "", control.ErrInvalidTarget
		}
		return bridgecontract.LANTargetPrefix + value, nil
	case control.TargetGathering:
		id, err := uuid.Parse(value)
		if err != nil || id == uuid.Nil {
			return "", control.ErrInvalidTarget
		}
		return id.String(), nil
	}
	return "", control.ErrInvalidTarget
}

// joinGathering joins the experience and maps its typed assignment to the proxy target syntax.
func (s *Service) joinGathering(ctx context.Context, account *authcache.Account, id uuid.UUID) (string, error) {
	address, err := s.cfg.JoinGathering(ctx, account, id)
	if err != nil {
		return "", fmt.Errorf("launcher: join gathering: %w", err)
	}
	target, err := gatheringTarget(address)
	if err != nil {
		return "", err
	}
	info := address.DestinationInfo
	s.logger.Info("gathering joined", "experience", id, "protocol", address.NetworkProtocol,
		"server_id", info.ServerID, "world_id", info.WorldID, "scenario_id", info.ScenarioID)
	return target, nil
}

// gatheringTarget names the signaling the assignment selects, as gophertunnel's
// realms.Networks.Experience reads it: HTTP signaling probed at host:port for NETHERNET, and JSON-RPC
// signaling to the NetherNet ID for NETHERNET_JSONRPC. DEFAULT names a RakNet server and is refused.
func gatheringTarget(address *gatherings.Address) (string, error) {
	if address == nil {
		return "", errors.New("launcher: gathering returned no address")
	}
	switch protocol := realms.ParseNetworkProtocol(string(address.NetworkProtocol)); protocol {
	case realms.NetworkProtocolDefault, "":
		return "", errors.New("launcher: gathering assigned a RakNet server, which is no longer supported")
	case realms.NetworkProtocolNetherNet:
		host := strings.TrimSpace(address.IPv4Address)
		if host == "" || address.Port == 0 {
			return "", fmt.Errorf("launcher: %s assignment has no host or port", protocol)
		}
		return bridgecontract.NetherNetTargetPrefix + bridgecontract.NetherNetSignalingHTTP + "/" +
			net.JoinHostPort(host, strconv.Itoa(int(address.Port))), nil
	case realms.NetworkProtocolNetherNetJSONRPC:
		id := strings.TrimSpace(address.NetherNetID)
		if id == "" {
			return "", errors.New("launcher: NetherNet assignment has no NetherNet ID")
		}
		return bridgecontract.NetherNetTargetPrefix + bridgecontract.NetherNetSignalingJSONRPC + "/" + id, nil
	default:
		return "", fmt.Errorf("launcher: unsupported gathering network protocol %q", address.NetworkProtocol)
	}
}

// SignOut deletes the cached Microsoft tokens and reports the signed-out state. The running
// process stops using the account; a new sign-in needs the device-code flow and a core restart.
func (s *Service) SignOut() error {
	if s.cfg.Account == nil {
		return control.ErrSignedOut
	}
	s.mu.Lock()
	s.signedOut.Store(true)
	s.snap = snapshot{}
	s.mu.Unlock()
	if s.presence != nil {
		s.presence.Close()
	}
	if s.cinnabar != nil {
		s.cinnabar.Close()
	}
	_ = s.cfg.Account.Close()
	s.disk.Lock()
	wait, cancel := context.WithTimeout(context.Background(), 5*time.Second)
	failed := authcache.Remove(wait, s.cfg.AuthCache, s.cfg.Remove) != nil
	cancel()
	if s.cfg.CacheFile != "" {
		if err := s.cfg.Remove(s.cfg.CacheFile); err != nil && !errors.Is(err, os.ErrNotExist) {
			failed = true
		}
	}
	s.disk.Unlock()
	if s.cfg.Selector != nil {
		s.cfg.Selector.Set("")
	}
	if s.cfg.Store != nil {
		s.cfg.Store.SetAuth(control.AuthV1{State: control.AuthSignedOut})
	}
	if failed {
		return errors.New("launcher: remove cached tokens")
	}
	return nil
}

// PublishSignedIn reports the signed-in state with the XUID as soon as a cached token names it, then
// again with the gamertag when it can be read.
func (s *Service) PublishSignedIn(ctx context.Context) {
	if s.cfg.Store == nil || s.cfg.Account == nil {
		return
	}
	state := control.AuthV1{State: control.AuthSignedIn, XUID: s.cfg.AccountXUID(ctx, s.cfg.Account)}
	if state.XUID != "" {
		s.setSignedIn(state)
	}
	if tag, err := s.cfg.Gamertag(ctx, s.cfg.Account); err == nil {
		state.Gamertag = tag
	}
	// The lookup fetches a first sign-in's token, but a token rotation can also have dropped it.
	if xuid := s.cfg.AccountXUID(ctx, s.cfg.Account); xuid != "" {
		state.XUID = xuid
	}
	s.setSignedIn(state)
}

// setSignedIn publishes state unless the account signed out or ended.
func (s *Service) setSignedIn(state control.AuthV1) {
	s.mu.Lock()
	defer s.mu.Unlock()
	if _, err := s.source(); err == nil {
		s.cfg.Store.SetAuth(state)
	}
}

// ReportEndedSignIn waits until the account's saved sign-in is rejected, replaced or removed, then
// withdraws its identity by reporting a failure, on which the client checks the saved sign-in again.
// It reports nothing if the player signed out, and returns when ctx or the account ends.
func (s *Service) ReportEndedSignIn(ctx context.Context) {
	if s.cfg.Store == nil || s.cfg.Account == nil || !s.cfg.Account.WaitSignInEnded(ctx) {
		return
	}
	s.mu.Lock()
	defer s.mu.Unlock()
	if !s.signedOut.Load() {
		s.cfg.Store.SetAuth(control.AuthV1{State: control.AuthFailed, Reason: "Your Microsoft sign-in is no longer valid. Sign in again."})
	}
}

// DeviceRequest is an authcache.Config.Request that publishes the device code to store and
// writes the standard prompt line to w; it publishes a sanitized failure reason on error.
func DeviceRequest(store *control.Store) func(context.Context, io.Writer) (*oauth2.Token, error) {
	return func(ctx context.Context, w io.Writer) (*oauth2.Token, error) {
		token, err := (authflow.DeviceFlow{}).Request(ctx, func(device *oauth2.DeviceAuthResponse) error {
			if store != nil {
				store.SetAuth(control.AuthV1{
					State: control.AuthAwaitingCode, VerificationURI: device.VerificationURI, UserCode: device.UserCode,
				})
			}
			_, err := fmt.Fprintf(w, "Authenticate at %v using the code %v.\n", device.VerificationURI, device.UserCode)
			return err
		})
		if err != nil {
			if store != nil {
				store.SetAuth(control.AuthV1{State: control.AuthFailed, Reason: "Microsoft sign-in did not complete."})
			}
			return nil, err
		}
		_, _ = w.Write([]byte("Authentication successful.\n"))
		return token, nil
	}
}

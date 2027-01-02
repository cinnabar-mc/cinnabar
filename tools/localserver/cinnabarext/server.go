package cinnabarext

import (
	"crypto/ed25519"
	"crypto/rand"
	"encoding/hex"
	"errors"
	"fmt"
	"io"
	"log/slog"
	"net"
	"net/netip"
	"net/url"
	"slices"
	"strconv"
	"strings"
	"sync"
	"time"

	"github.com/google/uuid"
)

// DeliveryOrigin is the origin of every offered package URL when Config.DeliveryURL is empty. It
// is a reserved name (RFC 6761) that never resolves, so a client then takes a bundle only from its
// digest cache, which `cinnabar-cxb seed-cache` fills.
const DeliveryOrigin = "https://cxb.invalid"

// Fallback is the offer's description of what a player without the client part gets.
const Fallback = "Without the client part the server plays exactly as it does for any Bedrock client."

// MediaGPUBytes is the shared GPU reservation for scene, media and world drawing.
// It covers a 1280x720 RGBA surface with headroom for retained geometry.
const MediaGPUBytes = 16 << 20

// nonceBytes is the size of the Accept's server challenge and session, as the client checks them.
const nonceBytes = 32

// Config is what New offers: the server key that signs the offer and every Accept, the
// audience players join by, the deployment revision and the bundles.
type Config struct {
	Key ed25519.PrivateKey
	// Audience is the host:port players join by, exactly as the client canonicalizes the address
	// it was given, for example 127.0.0.1:19132.
	Audience string
	Revision uint64
	Bundles  []Bundle
	// BundleDirectory loads validated .cxb files when Bundles is empty.
	BundleDirectory string
	// AllowedCapabilities rejects bundles requesting capabilities outside this set; nil allows all implemented capabilities.
	AllowedCapabilities *Permissions
	// DeliveryURL is the public HTTPS directory clients download bundles from, each served as
	// BundleName, for example https://mods.example.com/bundles. Its host is a name, not an IP
	// address. Empty offers bundles only to
	// clients that already hold them.
	DeliveryURL string
	// MediaOrigins are canonical HTTPS origins added to the offer for media descriptor URLs.
	MediaOrigins []string
	// Log receives one line per client part that starts or falls back; nil discards.
	Log *slog.Logger
	// Now and Rand default to the wall clock and crypto/rand.
	Now  func() time.Time
	Rand io.Reader
}

// Server is the server half of client parts. It offers the bundles in a signed marker, wraps
// Dragonfly's listeners so that each connection runs the signed handshake on the carrier, and
// carries typed channel messages between a player's active client part and the Experience whose
// id is the bundle id. A connection that breaks any rule falls back silently: its client part
// gets nothing more and its messages are ignored, while the player stays connected.
//
// Its send and world-change methods may be called from any goroutine.
type Server struct {
	key     ed25519.PrivateKey
	offer   Offer
	digest  string
	marker  Marker
	bundles map[string]*Bundle
	log     *slog.Logger
	now     func() time.Time

	randMu sync.Mutex
	rand   io.Reader

	// receive gets the valid messages of client parts; nil drops them.
	receive func(player uuid.UUID, source PlayerSession, exp, channel string, schema uint16, payload []Scalar)
	// epoch learns of each v2 client part that moved to a new world epoch; nil drops them.
	epoch func(player uuid.UUID, source PlayerSession, exp string)

	// transferMu serializes activation, preparation and publication, before connection locks.
	transferMu sync.Mutex

	mu sync.Mutex
	// pending holds connections until Dragonfly accepts their login.
	pending map[*Conn]struct{}
	// connections holds admitted sessions, including those whose client part activates later.
	connections map[uuid.UUID]*Conn
	handlers    map[Route]func(uuid.UUID, Record)
}

// New signs the offer of cfg.Bundles.
func New(cfg Config) (*Server, error) {
	if cfg.BundleDirectory != "" {
		if len(cfg.Bundles) != 0 {
			return nil, errors.New("set Bundles or BundleDirectory, not both")
		}
		var err error
		cfg.Bundles, err = ReadBundles(cfg.BundleDirectory)
		if err != nil {
			return nil, err
		}
	}
	if len(cfg.Key) != ed25519.PrivateKeySize {
		return nil, errors.New("no server key")
	}
	if err := checkAudience(cfg.Audience); err != nil {
		return nil, err
	}
	s := &Server{
		key:         cfg.Key,
		bundles:     make(map[string]*Bundle, len(cfg.Bundles)),
		log:         cfg.Log,
		now:         cfg.Now,
		rand:        cfg.Rand,
		connections: make(map[uuid.UUID]*Conn),
		pending:     make(map[*Conn]struct{}),
		handlers:    make(map[Route]func(uuid.UUID, Record)),
	}
	if s.log == nil {
		s.log = slog.New(slog.DiscardHandler)
	}
	if s.now == nil {
		s.now = time.Now
	}
	if s.rand == nil {
		s.rand = rand.Reader
	}
	offer, err := s.newOffer(cfg)
	if err != nil {
		return nil, err
	}
	document, err := Sign(OfferDomain, offer, s.key)
	if err != nil {
		return nil, err
	}
	payload, err := Encode(offer)
	if err != nil {
		return nil, err
	}
	s.offer, s.digest = offer, Digest(payload)
	s.marker = Marker{ServerKey: offer.ServerKey, Offer: document}
	marker, err := Encode(s.marker)
	if err != nil {
		return nil, err
	}
	if len(payload) > MaxMarkerBytes/2 || len(marker) > MaxMarkerBytes {
		return nil, fmt.Errorf("the offer does not fit the client's %d-byte marker", MaxMarkerBytes)
	}
	return s, nil
}

// newOffer is the offer of cfg.Bundles in order: their permissions, the delivery and media
// origins, as much memory as the client gives that many guests, and GPU memory for surfaces.
func (s *Server) newOffer(cfg Config) (Offer, error) {
	if len(cfg.Bundles) == 0 || len(cfg.Bundles) > MaxBundles {
		return Offer{}, fmt.Errorf("%d bundles; an offer holds 1 to %d", len(cfg.Bundles), MaxBundles)
	}
	origin, directory := DeliveryOrigin, DeliveryOrigin
	if cfg.DeliveryURL != "" {
		var err error
		if origin, err = deliveryOrigin(cfg.DeliveryURL); err != nil {
			return Offer{}, err
		}
		directory = strings.TrimSuffix(cfg.DeliveryURL, "/")
	}
	offer := Offer{
		Version:   WireVersion,
		Audience:  cfg.Audience,
		ServerKey: PublicKey(s.key),
		Revision:  cfg.Revision,
		Scope: Scope{
			Origins:     []string{origin},
			MemoryBytes: min(MaxSessionMemory, uint64(len(cfg.Bundles))*MaxGuestMemory),
		},
		Fallback: Fallback,
		Carrier:  Carrier,
	}
	for _, origin := range cfg.MediaOrigins {
		if !slices.Contains(offer.Scope.Origins, origin) {
			offer.Scope.Origins = append(offer.Scope.Origins, origin)
		}
	}
	if len(offer.Scope.Origins) > MaxOrigins {
		return Offer{}, fmt.Errorf("%d origins; an offer holds at most %d", len(offer.Scope.Origins), MaxOrigins)
	}
	var total uint64
	for _, b := range cfg.Bundles {
		if cfg.AllowedCapabilities != nil && b.Manifest.Permissions & ^*cfg.AllowedCapabilities != 0 {
			return Offer{}, fmt.Errorf("bundle %q requests disallowed capabilities", b.Manifest.ID)
		}
		if s.bundles[b.Manifest.ID] != nil {
			return Offer{}, fmt.Errorf("bundle %q offered twice", b.Manifest.ID)
		}
		s.bundles[b.Manifest.ID] = &b
		name := BundleName(b)
		if len(directory)+1+len(name) > MaxURLBytes {
			return Offer{}, fmt.Errorf("package URLs over the client's %d bytes", MaxURLBytes)
		}
		total += b.Bytes
		offer.Scope.Permissions |= b.Manifest.Permissions
		offer.Packages = append(offer.Packages, PackageOffer{
			ID:           b.Manifest.ID,
			PublisherKey: b.Manifest.PublisherKey,
			Digest:       b.Digest,
			Bytes:        b.Bytes,
			URL:          directory + "/" + name,
		})
	}
	if offer.Scope.Permissions.Has(PermissionScene) || offer.Scope.Permissions.Has(PermissionMedia) || offer.Scope.Permissions.Has(PermissionWorldDraw) || offer.Scope.Permissions.Has(PermissionRenderPost) || offer.Scope.Permissions.Has(PermissionEntityHighlight) {
		offer.Scope.GPUBytes = MediaGPUBytes
	}
	if total > MaxExpandedBytes {
		return Offer{}, fmt.Errorf("bundles of %d bytes together, over the client's %d", total, MaxExpandedBytes)
	}
	return offer, nil
}

// BundleName is the file name a bundle is downloaded by: its digest, so a changed bundle never
// shares a name with an older one that a cache may still serve.
func BundleName(b Bundle) string {
	return b.Digest + bundleSuffix
}

// deliveryOrigin is the origin of a delivery directory as the client writes it: lower case and
// without the default port. It takes a host name only, since clients refuse private addresses. Its
// errors leave the URL out, which may hold credentials.
func deliveryOrigin(directory string) (string, error) {
	u, err := url.Parse(directory)
	if err != nil || u.Scheme != "https" || u.User != nil || strings.ContainsAny(directory, "?#") {
		return "", errors.New("the delivery URL is not an HTTPS directory such as https://mods.example.com/bundles")
	}
	host := strings.ToLower(u.Hostname())
	if _, err := netip.ParseAddr(host); err == nil || !canonicalHost(host) {
		return "", errors.New("the delivery URL needs a host name such as mods.example.com")
	}
	port := uint64(443)
	if u.Port() != "" {
		if port, err = strconv.ParseUint(u.Port(), 10, 16); err != nil || port == 0 {
			return "", errors.New("the delivery URL has an invalid port")
		}
	}
	if port == 443 {
		return "https://" + host, nil
	}
	return "https://" + host + ":" + strconv.FormatUint(port, 10), nil
}

// checkAudience accepts host:port only in the form the client canonicalizes an address to: a
// lowercase host, brackets around IPv6 and an explicit nonzero port without padding.
func checkAudience(audience string) error {
	host, port, err := net.SplitHostPort(audience)
	if err == nil {
		var n uint64
		if n, err = strconv.ParseUint(port, 10, 16); err == nil && n != 0 && canonicalHost(host) &&
			net.JoinHostPort(strings.ToLower(host), strconv.FormatUint(n, 10)) == audience &&
			!strings.HasSuffix(host, ".") {
			return nil
		}
	}
	return fmt.Errorf("audience %q is not a canonical host:port such as 127.0.0.1:19132", audience)
}

// canonicalHost accepts the ASCII host form emitted by the client's URL parser. IPs must
// already use their normalized spelling; numeric final labels cannot masquerade as DNS names.
func canonicalHost(host string) bool {
	if ip, err := netip.ParseAddr(host); err == nil {
		canonical := ip.String()
		if ip.Is4In6() {
			// WHATWG URL hosts use hex IPv6 segments even for IPv4-mapped addresses.
			bytes := ip.As16()
			canonical = fmt.Sprintf("::ffff:%x:%x", uint16(bytes[12])<<8|uint16(bytes[13]), uint16(bytes[14])<<8|uint16(bytes[15]))
		}
		return ip.Zone() == "" && canonical == host
	}
	if host == "" || strings.ContainsFunc(host, func(c rune) bool {
		return !(c >= 'a' && c <= 'z' || c >= '0' && c <= '9' || c == '-' || c == '.' || c == '_')
	}) {
		return false
	}
	last := host[strings.LastIndexByte(host, '.')+1:]
	if last == "" || !strings.ContainsFunc(last, func(c rune) bool { return c < '0' || c > '9' }) {
		return false
	}
	if digits, hex := strings.CutPrefix(last, "0x"); hex && !strings.ContainsFunc(digits, func(c rune) bool {
		return !(c >= '0' && c <= '9' || c >= 'a' && c <= 'f')
	}) {
		return false
	}
	return true
}

// Marker is the marker that the offer's resource pack holds.
func (s *Server) Marker() Marker {
	return s.marker
}

// Offer is the signed offer.
func (s *Server) Offer() Offer {
	return s.offer
}

// OnClientMessage sets the function that gets each valid message a player's client part sends,
// for the Experience exp whose id is the bundle id. It runs on that player's packet reader, so it
// must not block. Set it before the server listens.
func (s *Server) OnClientMessage(receive func(player uuid.UUID, source PlayerSession, exp, channel string, schema uint16, payload []Scalar)) {
	s.receive = receive
}

// OnEpoch sets the function told, once per Experience exp with an active client part, when that
// player's wire v2 client changed world epoch and kept its client part running, so the
// Experience can resend its state. It runs on that player's packet reader, so it must not block.
// Set it before the server listens.
func (s *Server) OnEpoch(epoch func(player uuid.UUID, source PlayerSession, exp string)) {
	s.epoch = epoch
}

// Declares reports whether the bundle of the Experience exp declares channel, revision schema,
// in the direction to the client.
func (s *Server) Declares(exp, channel string, schema uint16) bool {
	b := s.bundles[exp]
	return b != nil && slices.ContainsFunc(b.Manifest.Channels, func(c Channel) bool {
		return c.ID == channel && c.Schema == schema && c.Direction == ToClient
	})
}

// Send sends payload on channel, revision schema, to the client part of exp that player runs, in
// fragments on wire v2 when it does not fit inline. It reports false when the player has no
// active client part, the bundle was not granted messaging, the channel is not a declared
// to_client channel, the record does not fit it or the session's message limit, or the client's
// rate would be exceeded by the whole message.
func (s *Server) SendRecord(player uuid.UUID, exp, channel string, schema uint16, payload []Scalar) bool {
	s.mu.Lock()
	c := s.connections[player]
	s.mu.Unlock()
	return c != nil && c.send(exp, channel, schema, payload)
}

// PlayerSession returns the admitted connection, including a client part that has not activated.
func (s *Server) PlayerSession(player uuid.UUID) PlayerSession {
	s.mu.Lock()
	defer s.mu.Unlock()
	if c := s.connections[player]; c != nil {
		return c
	}
	return nil
}

// nonce is a fresh random value in lowercase hex, as the Accept's challenge and session.
func (s *Server) nonce() (string, error) {
	s.randMu.Lock()
	defer s.randMu.Unlock()
	b := make([]byte, nonceBytes)
	if _, err := io.ReadFull(s.rand, b); err != nil {
		return "", err
	}
	return hex.EncodeToString(b), nil
}

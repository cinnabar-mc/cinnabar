package proxy

import (
	"bytes"
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"log/slog"
	"net/http"
	"strings"
	"sync"
	"time"

	"github.com/google/uuid"
	"github.com/hashimthearab/rust-mcbe/core/internal/redact"
	"github.com/sandertv/gophertunnel/minecraft"
	"github.com/sandertv/gophertunnel/minecraft/protocol"
	"github.com/sandertv/gophertunnel/minecraft/protocol/login"
	"github.com/sandertv/gophertunnel/minecraft/protocol/packet"
	"github.com/sandertv/gophertunnel/minecraft/service"
)

// defaultManagedChatEndpoint is the retail Managed Chat (Chat Service) base URL.
const defaultManagedChatEndpoint = "https://chat.franchise.minecraft-services.net"

// managedChatUserAgent matches the libHttpClient user agent other Minecraft
// franchise services expect.
const managedChatUserAgent = "libhttpclient/1.0.0.0"

const (
	maxManagedChatResponseBytes = 64 << 10
	managedChatSignTimeout      = 10 * time.Second
)

// chatSigner is the signing capability the relay needs; tests substitute it.
type chatSigner interface {
	SignManagedChat(ctx context.Context, roomID, message string) (protocol.SignedChat, error)
}

// managedChatSigner requests a Chat Service signature as the upstream
// account. It is safe for concurrent use and holds no per-message state.
type managedChatSigner struct {
	src        service.TokenSource
	httpClient *http.Client
	endpoint   string
}

func newManagedChatSigner(src service.TokenSource, httpClient *http.Client) *managedChatSigner {
	if httpClient == nil {
		httpClient = http.DefaultClient
	}
	return &managedChatSigner{src: src, httpClient: httpClient, endpoint: defaultManagedChatEndpoint}
}

// SignManagedChat asks the Chat service to scan and sign message for roomID
// (the upstream StartGame LevelID). The sender identity comes from the
// presenting service token, so the signature belongs to the upstream account.
func (s *managedChatSigner) SignManagedChat(ctx context.Context, roomID, message string) (protocol.SignedChat, error) {
	if s == nil || s.src == nil {
		return protocol.SignedChat{}, errors.New("managed chat: no token source")
	}
	if roomID == "" {
		return protocol.SignedChat{}, errors.New("managed chat: room ID cannot be empty")
	}
	if message == "" {
		return protocol.SignedChat{}, errors.New("managed chat: message cannot be empty")
	}
	ctx, cancel := context.WithTimeout(ctx, managedChatSignTimeout)
	defer cancel()

	body, err := json.Marshal(managedChatSignRequest{
		RoomID:    roomID,
		MessageID: uuid.NewString(),
		Message:   message,
	})
	if err != nil {
		return protocol.SignedChat{}, fmt.Errorf("managed chat: encode sign request: %w", err)
	}
	token, err := s.src.ServiceToken(ctx)
	if err != nil {
		return protocol.SignedChat{}, fmt.Errorf("managed chat: request service token: %w", err)
	}
	if token == nil {
		return protocol.SignedChat{}, errors.New("managed chat: empty service token")
	}
	endpoint := s.endpoint
	if endpoint == "" {
		endpoint = defaultManagedChatEndpoint
	}
	req, err := http.NewRequestWithContext(ctx, http.MethodPost, strings.TrimRight(endpoint, "/")+"/api/v1.0/chat/sign", bytes.NewReader(body))
	if err != nil {
		return protocol.SignedChat{}, fmt.Errorf("managed chat: make sign request: %w", err)
	}
	req.Header.Set("User-Agent", managedChatUserAgent)
	req.Header.Set("Content-Type", "application/json")
	token.SetAuthHeader(req)

	response, err := s.httpClient.Do(req)
	if err != nil {
		return protocol.SignedChat{}, fmt.Errorf("managed chat: sign request: %w", err)
	}
	defer func() { _ = response.Body.Close() }()
	// A rejected token is evicted before the body is read, so a body that never
	// arrives cannot leave the token cached for the next message.
	if response.StatusCode == http.StatusUnauthorized {
		s.invalidateServiceToken(ctx, token)
	}
	data, err := io.ReadAll(io.LimitReader(response.Body, maxManagedChatResponseBytes+1))
	if err != nil {
		return protocol.SignedChat{}, fmt.Errorf("managed chat: read sign response: %w", err)
	}
	if response.StatusCode != http.StatusOK {
		return protocol.SignedChat{}, fmt.Errorf("managed chat: sign request failed with status %s", response.Status)
	}
	if len(data) > maxManagedChatResponseBytes {
		return protocol.SignedChat{}, errors.New("managed chat: sign response too large")
	}
	var decoded struct {
		Result *managedChatSignResult `json:"result"`
	}
	if err := json.Unmarshal(data, &decoded); err != nil {
		return protocol.SignedChat{}, fmt.Errorf("managed chat: decode sign response: %w", err)
	}
	if decoded.Result == nil || !decoded.Result.valid() {
		return protocol.SignedChat{}, errors.New("managed chat: invalid sign response")
	}
	return decoded.Result.protocol(), nil
}

// contextTokenInvalidator is implemented by sources that can end a rejected
// token's eviction as soon as the signing context does.
type contextTokenInvalidator interface {
	InvalidateServiceTokenContext(context.Context, *service.Token)
}

// invalidateServiceToken evicts a token the service refused, preferring the
// context-aware path so signing teardown never waits on account bookkeeping.
func (s *managedChatSigner) invalidateServiceToken(ctx context.Context, token *service.Token) {
	if invalidator, ok := s.src.(contextTokenInvalidator); ok {
		invalidator.InvalidateServiceTokenContext(ctx, token)
		return
	}
	if invalidator, ok := s.src.(service.TokenInvalidator); ok {
		invalidator.InvalidateServiceToken(token)
	}
}

// managedChatSignRequest is the Chat Service sign request body. XUID is
// deliberately omitted: the service derives the sender from the token, which
// is what binds the signature to the upstream account rather than the local client's.
type managedChatSignRequest struct {
	RoomID    string `json:"roomId"`
	MessageID string `json:"messageId"`
	Message   string `json:"message"`
}

// managedChatSignResult is the Chat Service sign response payload.
type managedChatSignResult struct {
	RoomID       string `json:"roomId"`
	XUID         string `json:"xuid"`
	MessageID    string `json:"messageId"`
	ScanText     string `json:"scanText"`
	RedactedText string `json:"redactedText"`
	Signature    string `json:"signature"`
	KeyID        string `json:"kid"`
	AuthorName   string `json:"authorName"`
}

func (r managedChatSignResult) valid() bool {
	return r.KeyID != "" && r.XUID != "" && r.RoomID != "" && r.MessageID != "" &&
		r.ScanText != "" && r.RedactedText != "" && r.Signature != "" && r.AuthorName != ""
}

func (r managedChatSignResult) protocol() protocol.SignedChat {
	return protocol.SignedChat{
		KeyID:        r.KeyID,
		SenderID:     r.XUID,
		MessageID:    r.MessageID,
		ScanText:     r.ScanText,
		RedactedText: r.RedactedText,
		AuthorName:   r.AuthorName,
		Signature:    r.Signature,
	}
}

// managedChatConfig is the upstream Managed Chat state captured at connect
// time, before the observing wrappers hide GameData and IdentityData.
type managedChatConfig struct {
	enabled  bool
	roomID   string
	identity login.IdentityData
	signer   chatSigner
	logger   *slog.Logger
}

func (cfg *managedChatConfig) canSign() bool {
	return cfg != nil && cfg.enabled && cfg.signer != nil && cfg.roomID != "" && cfg.identity.XUID != ""
}

// captureManagedChat captures the upstream Managed Chat state while the dialled
// connection is still unwrapped. tokens is non-nil only when the login used the
// signed-in account, so offline and keyless-fallback joins keep legacy text.
func captureManagedChat(
	upstream upstreamSession,
	tokens service.TokenSource,
	httpClient *http.Client,
	logger *slog.Logger,
) *managedChatConfig {
	game, ok := upstream.(interface{ GameData() minecraft.GameData })
	if !ok {
		return nil
	}
	data := game.GameData()
	if !data.ManagedChatEnabled {
		return nil
	}
	cfg := &managedChatConfig{
		enabled:  true,
		roomID:   data.LevelID,
		identity: upstream.IdentityData(),
		logger:   logger,
	}
	switch {
	case tokens == nil:
		warnManagedChatUnavailable(logger, "no_account")
	case cfg.roomID == "":
		warnManagedChatUnavailable(logger, "no_room_id")
	case cfg.identity.XUID == "":
		warnManagedChatUnavailable(logger, "no_upstream_xuid")
	default:
		cfg.signer = newManagedChatSigner(tokens, httpClient)
	}
	return cfg
}

func warnManagedChatUnavailable(logger *slog.Logger, reason string) {
	if logger == nil {
		return
	}
	logger.Warn("managed chat unavailable; outbound chat will use legacy text", "reason", reason)
}

type managedChatRequest struct {
	text packet.Text
}

type managedChatOutcome struct {
	signed   *protocol.SignedChat
	fallback *packet.Text
}

// managedChatQueue signs outbound chat asynchronously in FIFO order. Enqueue
// never blocks the relay pump, and the pump writes completed outcomes between
// forwarded batches, so signing latency cannot hold up movement packets or
// split an inbound batch.
type managedChatQueue struct {
	ctx    context.Context
	cancel context.CancelFunc
	cfg    *managedChatConfig
	logger *slog.Logger

	mu       sync.Mutex
	closed   bool
	requests []managedChatRequest
	outcomes []managedChatOutcome
	wake     chan struct{}
	ready    chan struct{}
	done     chan struct{}
}

func newManagedChatQueue(ctx context.Context, cfg *managedChatConfig) *managedChatQueue {
	queueCtx, cancel := context.WithCancel(ctx)
	logger := cfg.logger
	if logger == nil {
		logger = slog.Default()
	}
	queue := &managedChatQueue{
		ctx:    queueCtx,
		cancel: cancel,
		cfg:    cfg,
		logger: logger,
		wake:   make(chan struct{}, 1),
		ready:  make(chan struct{}, 1),
		done:   make(chan struct{}),
	}
	go queue.run()
	return queue
}

func (q *managedChatQueue) run() {
	defer close(q.done)
	for {
		req, ok := q.nextRequest()
		if !ok {
			return
		}
		signed, err := q.cfg.signer.SignManagedChat(q.ctx, q.cfg.roomID, req.text.Message)
		if q.ctx.Err() != nil {
			return
		}
		if err == nil && !validSignedChat(signed) {
			err = errors.New("managed chat service returned an incomplete signature")
		}
		if err == nil && signed.SenderID != q.cfg.identity.XUID {
			err = errors.New("managed chat service signed a different sender than the upstream identity")
		}
		var outcome managedChatOutcome
		if err != nil {
			q.logger.Warn("outbound chat signing failed; forwarding legacy text", "error", redact.Error(err))
			fallback := new(packet.Text)
			*fallback = req.text
			outcome.fallback = fallback
		} else {
			outcome.signed = &signed
		}
		q.publish(outcome)
	}
}

func validSignedChat(signed protocol.SignedChat) bool {
	return signed.KeyID != "" && signed.SenderID != "" && signed.MessageID != "" &&
		signed.ScanText != "" && signed.RedactedText != "" && signed.AuthorName != "" && signed.Signature != ""
}

func (q *managedChatQueue) nextRequest() (managedChatRequest, bool) {
	for {
		q.mu.Lock()
		if q.closed {
			q.mu.Unlock()
			return managedChatRequest{}, false
		}
		if len(q.requests) != 0 {
			req := q.requests[0]
			q.requests[0] = managedChatRequest{}
			q.requests = q.requests[1:]
			q.mu.Unlock()
			return req, true
		}
		q.mu.Unlock()
		select {
		case <-q.wake:
		case <-q.ctx.Done():
			return managedChatRequest{}, false
		}
	}
}

func (q *managedChatQueue) publish(outcome managedChatOutcome) {
	q.mu.Lock()
	if q.closed {
		q.mu.Unlock()
		return
	}
	q.outcomes = append(q.outcomes, outcome)
	q.mu.Unlock()
	select {
	case q.ready <- struct{}{}:
	default:
	}
}

// enqueue accepts text for asynchronous signing. It reports false once the
// queue is closed, leaving the caller to forward the legacy packet.
func (q *managedChatQueue) enqueue(text *packet.Text) bool {
	q.mu.Lock()
	if q.closed {
		q.mu.Unlock()
		return false
	}
	q.requests = append(q.requests, managedChatRequest{text: *text})
	q.mu.Unlock()
	select {
	case q.wake <- struct{}{}:
	default:
	}
	return true
}

func (q *managedChatQueue) takeReady() []managedChatOutcome {
	q.mu.Lock()
	defer q.mu.Unlock()
	if len(q.outcomes) == 0 {
		return nil
	}
	outcomes := q.outcomes
	q.outcomes = nil
	return outcomes
}

// stop ends signing, cancelling a request still in flight and dropping queued
// ones. Outcomes already published stay for a final flush.
func (q *managedChatQueue) stop() {
	q.mu.Lock()
	if !q.closed {
		q.closed = true
		q.requests = nil
		q.mu.Unlock()
		q.cancel()
	} else {
		q.mu.Unlock()
	}
	<-q.done
}

func (q *managedChatQueue) close() {
	q.stop()
	q.mu.Lock()
	q.outcomes = nil
	q.mu.Unlock()
}

// errManagedChatReady wakes the pump to write signing outcomes between source batches.
var errManagedChatReady = errors.New("proxy: managed chat outcome ready")

// forwardPacketWithManagedChat forwards raw or enqueues its chat Text for
// signing conversion, leaving non-chat packets and other payloads untouched.
func forwardPacketWithManagedChat(
	destination packetSession,
	raw minecraft.RawPacket,
	identity login.IdentityData,
	queue *managedChatQueue,
) error {
	if queue == nil {
		return forwardPacket(destination, raw, identity)
	}
	rewritten := len(raw.Decoded) > 1
	for _, value := range raw.Decoded {
		if text, ok := value.(*packet.Text); ok && text.TextType == packet.TextTypeChat {
			rewritten = true
		} else if normalizeUpstreamIdentity(value, identity) != value {
			rewritten = true
		}
	}
	if !rewritten {
		return destination.WritePacketRaw(raw.Data)
	}
	for _, value := range raw.Decoded {
		if text, ok := value.(*packet.Text); ok && text.TextType == packet.TextTypeChat && queue.enqueue(text) {
			continue
		}
		if err := destination.WritePacket(normalizeUpstreamIdentity(value, identity)); err != nil {
			return err
		}
	}
	return nil
}

// flushManagedChat writes completed outcomes as their own outbound batch.
func flushManagedChat(queue *managedChatQueue, reader *packetReader, fromDownstream bool) error {
	outcomes := queue.takeReady()
	if len(outcomes) == 0 {
		return nil
	}
	for _, outcome := range outcomes {
		var value packet.Packet
		if outcome.signed != nil {
			value = &packet.Chat{SignedChat: *outcome.signed}
		} else {
			value = normalizeUpstreamIdentity(outcome.fallback, queue.cfg.identity)
		}
		if err := reader.destination.WritePacket(value); err != nil {
			return attributeRelayError(err, fromDownstream)
		}
	}
	return reader.Flush()
}

// drainManagedChat ends signing when the source's terminal error ends the
// relay. A request still in flight is cancelled rather than delaying teardown;
// only outcomes that had already reached the pump are delivered.
func drainManagedChat(queue *managedChatQueue, reader *packetReader, fromDownstream bool) error {
	if queue.ctx.Err() != nil {
		queue.close()
		return nil
	}
	queue.stop()
	return flushManagedChat(queue, reader, fromDownstream)
}

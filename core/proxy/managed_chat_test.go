package proxy

import (
	"bytes"
	"context"
	"encoding/json"
	"errors"
	"io"
	"log/slog"
	"net/http"
	"net/http/httptest"
	"strconv"
	"strings"
	"sync"
	"testing"
	"time"

	"github.com/google/uuid"
	"github.com/hashimthearab/rust-mcbe/core/authcache"
	"github.com/hashimthearab/rust-mcbe/core/internal/testwait"
	"github.com/sandertv/gophertunnel/minecraft"
	"github.com/sandertv/gophertunnel/minecraft/protocol"
	"github.com/sandertv/gophertunnel/minecraft/protocol/login"
	"github.com/sandertv/gophertunnel/minecraft/protocol/packet"
	"github.com/sandertv/gophertunnel/minecraft/resource"
	"github.com/sandertv/gophertunnel/minecraft/service"
	"golang.org/x/oauth2"
)

var testManagedChatIdentity = login.IdentityData{
	DisplayName: "Upstream Player",
	XUID:        "2535",
	Identity:    "00000000-0000-0000-0000-000000000001",
}

// testManagedChatTokenSource records service token requests and rejections.
type testManagedChatTokenSource struct {
	mu          sync.Mutex
	token       *service.Token
	err         error
	calls       int
	invalidated []*service.Token
}

func (s *testManagedChatTokenSource) ServiceToken(context.Context) (*service.Token, error) {
	s.mu.Lock()
	defer s.mu.Unlock()
	s.calls++
	if s.err != nil {
		return nil, s.err
	}
	return s.token, nil
}

func (s *testManagedChatTokenSource) InvalidateServiceToken(token *service.Token) {
	s.mu.Lock()
	defer s.mu.Unlock()
	s.invalidated = append(s.invalidated, token)
}

func (s *testManagedChatTokenSource) state() (int, []*service.Token) {
	s.mu.Lock()
	defer s.mu.Unlock()
	return s.calls, append([]*service.Token(nil), s.invalidated...)
}

// testManagedChatContextTokenSource adds the context-aware invalidation path, so a
// test can tell which one a rejected token took.
type testManagedChatContextTokenSource struct {
	testManagedChatTokenSource
	contexts int
	ctx      context.Context
}

func (s *testManagedChatContextTokenSource) InvalidateServiceTokenContext(ctx context.Context, _ *service.Token) {
	s.mu.Lock()
	defer s.mu.Unlock()
	s.contexts++
	s.ctx = ctx
}

type managedChatSignCall struct {
	roomID  string
	message string
}

type testManagedChatSigner struct {
	mu    sync.Mutex
	calls []managedChatSignCall
	sign  func(context.Context, string, string) (protocol.SignedChat, error)
}

func (s *testManagedChatSigner) SignManagedChat(ctx context.Context, roomID, message string) (protocol.SignedChat, error) {
	s.mu.Lock()
	s.calls = append(s.calls, managedChatSignCall{roomID: roomID, message: message})
	sign := s.sign
	s.mu.Unlock()
	if sign != nil {
		return sign(ctx, roomID, message)
	}
	return testSignedChat(message, testManagedChatIdentity.XUID), nil
}

func (s *testManagedChatSigner) recorded() []managedChatSignCall {
	s.mu.Lock()
	defer s.mu.Unlock()
	return append([]managedChatSignCall(nil), s.calls...)
}

func testSignedChat(message, xuid string) protocol.SignedChat {
	return protocol.SignedChat{
		KeyID:        "kid-1",
		SenderID:     xuid,
		MessageID:    "message-" + message,
		ScanText:     "scan:" + message,
		RedactedText: "redacted:" + message,
		AuthorName:   "Upstream Player",
		Signature:    "signature-" + message,
	}
}

func testManagedChatConfig(signer chatSigner, identity login.IdentityData) *managedChatConfig {
	return &managedChatConfig{
		enabled:  true,
		roomID:   "room-id",
		identity: identity,
		signer:   signer,
		logger:   slog.New(slog.DiscardHandler),
	}
}

// runManagedChatPump relays downstream batches until the test queues a terminal result.
func runManagedChatPump(t *testing.T, down *fakeDownstream, destination packetSession, cfg *managedChatConfig) <-chan error {
	t.Helper()
	done := make(chan error, 1)
	go func() {
		done <- pumpPacketsWithManagedChat(context.Background(), nil, down, destination, true, cfg)
	}()
	return done
}

// endManagedChatPump queues a source EOF and returns the pump's terminal error.
func endManagedChatPump(t *testing.T, down *fakeDownstream, done <-chan error) error {
	t.Helper()
	down.batchReads <- batchResult{err: io.EOF}
	select {
	case err := <-done:
		return err
	case <-time.After(5 * time.Second):
		t.Fatal("managed chat pump did not stop after EOF")
		return nil
	}
}

type roundTripFunc func(*http.Request) (*http.Response, error)

func (f roundTripFunc) RoundTrip(req *http.Request) (*http.Response, error) { return f(req) }

// failingBody is a response body whose read always fails.
type failingBody struct{}

func (failingBody) Read([]byte) (int, error) { return 0, errors.New("body read failed") }
func (failingBody) Close() error             { return nil }

func managedChatResponse(body string) *http.Response {
	return &http.Response{
		StatusCode: http.StatusOK,
		Status:     "200 OK",
		Header:     make(http.Header),
		Body:       io.NopCloser(strings.NewReader(body)),
	}
}

// managedChatResult echoes the request IDs unless a test overrides them.
func managedChatResult(request managedChatSignRequest, fields map[string]string) string {
	result := map[string]string{
		"roomId":       request.RoomID,
		"xuid":         "2535",
		"messageId":    request.MessageID,
		"scanText":     "scan-text",
		"redactedText": "redacted-text",
		"signature":    "signature",
		"kid":          "kid",
		"authorName":   "Upstream Player",
	}
	for key, value := range fields {
		result[key] = value
	}
	data, err := json.Marshal(map[string]any{"result": result})
	if err != nil {
		panic(err)
	}
	return string(data)
}

// managedChatReply makes a successful HTTP response with the given field overrides.
func managedChatReply(fields map[string]string) roundTripFunc {
	return func(req *http.Request) (*http.Response, error) {
		var request managedChatSignRequest
		if err := json.NewDecoder(req.Body).Decode(&request); err != nil {
			return nil, err
		}
		return managedChatResponse(managedChatResult(request, fields)), nil
	}
}

func TestManagedChatSignerRequestAndResponse(t *testing.T) {
	type captured struct {
		method     string
		path       string
		auth       string
		userAgent  string
		contentTyp string
		body       []byte
	}
	requests := make(chan captured, 1)
	server := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		body, err := io.ReadAll(r.Body)
		if err != nil {
			http.Error(w, err.Error(), http.StatusBadRequest)
			return
		}
		requests <- captured{
			method:     r.Method,
			path:       r.URL.Path,
			auth:       r.Header.Get("Authorization"),
			userAgent:  r.Header.Get("User-Agent"),
			contentTyp: r.Header.Get("Content-Type"),
			body:       body,
		}
		var request managedChatSignRequest
		if err := json.Unmarshal(body, &request); err != nil {
			http.Error(w, err.Error(), http.StatusBadRequest)
			return
		}
		w.Header().Set("Content-Type", "application/json")
		_, _ = w.Write([]byte(managedChatResult(request, nil)))
	}))
	defer server.Close()

	token := &service.Token{AuthorizationHeader: "Bearer upstream-token"}
	source := &testManagedChatTokenSource{token: token}
	signer := newManagedChatSigner(source, server.Client())
	signer.endpoint = server.URL + "/"
	got, err := signer.SignManagedChat(context.Background(), "room-id", "hello world")
	if err != nil {
		t.Fatalf("SignManagedChat() error = %v", err)
	}
	request := <-requests
	if request.method != http.MethodPost || request.path != "/api/v1.0/chat/sign" {
		t.Fatalf("request = %s %s, want POST /api/v1.0/chat/sign", request.method, request.path)
	}
	if request.auth != "Bearer upstream-token" {
		t.Fatalf("Authorization = %q", request.auth)
	}
	if request.userAgent != managedChatUserAgent || request.contentTyp != "application/json" {
		t.Fatalf("headers = User-Agent:%q Content-Type:%q", request.userAgent, request.contentTyp)
	}
	var rawBody map[string]any
	if err := json.Unmarshal(request.body, &rawBody); err != nil {
		t.Fatalf("request body is not JSON: %v", err)
	}
	if len(rawBody) != 3 {
		t.Fatalf("request body keys = %v, want roomId, messageId and message only", rawBody)
	}
	if _, ok := rawBody["xuid"]; ok {
		t.Fatal("request body included xuid; the Chat Service must derive the sender from the token")
	}
	var body managedChatSignRequest
	if err := json.Unmarshal(request.body, &body); err != nil {
		t.Fatalf("decode request body: %v", err)
	}
	if body.RoomID != "room-id" || body.Message != "hello world" {
		t.Fatalf("request body = %#v", body)
	}
	if _, err := uuid.Parse(body.MessageID); err != nil {
		t.Fatalf("messageId = %q, want a UUID: %v", body.MessageID, err)
	}
	want := protocol.SignedChat{
		KeyID:        "kid",
		SenderID:     "2535",
		MessageID:    body.MessageID,
		ScanText:     "scan-text",
		RedactedText: "redacted-text",
		AuthorName:   "Upstream Player",
		Signature:    "signature",
	}
	if got != want {
		t.Fatalf("SignManagedChat() = %#v, want %#v", got, want)
	}
	if calls, invalidated := source.state(); calls != 1 || len(invalidated) != 0 {
		t.Fatalf("token source = %d calls, %d invalidations; want 1 call, 0 invalidations", calls, len(invalidated))
	}
}

func TestManagedChatSignerRejectsInvalidRequestsAndResponses(t *testing.T) {
	validToken := &service.Token{AuthorizationHeader: "Bearer upstream-token"}
	for _, field := range []string{"roomId", "xuid", "messageId", "scanText", "signature", "kid", "authorName"} {
		t.Run("empty-"+field, func(t *testing.T) {
			source := &testManagedChatTokenSource{token: validToken}
			signer := newManagedChatSigner(source, &http.Client{Transport: managedChatReply(map[string]string{field: ""})})
			if _, err := signer.SignManagedChat(context.Background(), "room-id", "hello"); err == nil {
				t.Fatalf("empty %s was accepted", field)
			}
		})
	}
	for _, field := range []string{"roomId", "messageId"} {
		t.Run("mismatched-"+field, func(t *testing.T) {
			source := &testManagedChatTokenSource{token: validToken}
			signer := newManagedChatSigner(source, &http.Client{Transport: managedChatReply(map[string]string{field: uuid.NewString()})})
			if _, err := signer.SignManagedChat(context.Background(), "room-id", "hello"); err == nil {
				t.Fatalf("accepted a signature for a different %s", field)
			}
		})
	}
	t.Run("unauthorized-invalidates-token", func(t *testing.T) {
		source := &testManagedChatTokenSource{token: validToken}
		signer := newManagedChatSigner(source, &http.Client{Transport: roundTripFunc(func(*http.Request) (*http.Response, error) {
			return &http.Response{
				StatusCode: http.StatusUnauthorized,
				Status:     "401 Unauthorized",
				Header:     make(http.Header),
				Body:       io.NopCloser(strings.NewReader("unauthorized")),
			}, nil
		})})
		if _, err := signer.SignManagedChat(context.Background(), "room-id", "hello"); err == nil || !strings.Contains(err.Error(), "401") {
			t.Fatalf("SignManagedChat() error = %v, want 401 failure", err)
		}
		calls, invalidated := source.state()
		if calls != 1 || len(invalidated) != 1 || invalidated[0] != validToken {
			t.Fatalf("token source = %d calls, invalidated %#v; want rejected token invalidated once", calls, invalidated)
		}
	})
	t.Run("unauthorized-invalidates-token-with-unreadable-body", func(t *testing.T) {
		source := &testManagedChatTokenSource{token: validToken}
		signer := newManagedChatSigner(source, &http.Client{Transport: roundTripFunc(func(*http.Request) (*http.Response, error) {
			return &http.Response{
				StatusCode: http.StatusUnauthorized,
				Status:     "401 Unauthorized",
				Header:     make(http.Header),
				Body:       failingBody{},
			}, nil
		})})
		if _, err := signer.SignManagedChat(context.Background(), "room-id", "hello"); err == nil || !strings.Contains(err.Error(), "read sign response") {
			t.Fatalf("SignManagedChat() error = %v, want body-read failure", err)
		}
		if _, invalidated := source.state(); len(invalidated) != 1 || invalidated[0] != validToken {
			t.Fatalf("invalidated %#v, want the rejected token despite the unreadable body", invalidated)
		}
	})
	t.Run("unreadable-body-without-unauthorized-does-not-invalidate", func(t *testing.T) {
		source := &testManagedChatTokenSource{token: validToken}
		signer := newManagedChatSigner(source, &http.Client{Transport: roundTripFunc(func(*http.Request) (*http.Response, error) {
			return &http.Response{
				StatusCode: http.StatusInternalServerError,
				Status:     "500 Internal Server Error",
				Header:     make(http.Header),
				Body:       failingBody{},
			}, nil
		})})
		if _, err := signer.SignManagedChat(context.Background(), "room-id", "hello"); err == nil {
			t.Fatal("500 response was accepted")
		}
		if _, invalidated := source.state(); len(invalidated) != 0 {
			t.Fatalf("unreadable 500 invalidated %d tokens, want none", len(invalidated))
		}
	})
	t.Run("unauthorized-uses-signing-context", func(t *testing.T) {
		source := &testManagedChatContextTokenSource{}
		source.token = validToken
		signer := newManagedChatSigner(source, &http.Client{Transport: roundTripFunc(func(*http.Request) (*http.Response, error) {
			return &http.Response{
				StatusCode: http.StatusUnauthorized,
				Status:     "401 Unauthorized",
				Header:     make(http.Header),
				Body:       io.NopCloser(strings.NewReader("unauthorized")),
			}, nil
		})})
		ctx, cancel := context.WithTimeout(context.Background(), time.Minute)
		defer cancel()
		if _, err := signer.SignManagedChat(ctx, "room-id", "hello"); err == nil {
			t.Fatal("401 response was accepted")
		}
		if source.contexts != 1 {
			t.Fatalf("context invalidations = %d, want the signing context used once", source.contexts)
		}
		if deadline, ok := source.ctx.Deadline(); !ok || !deadline.After(time.Now()) {
			t.Fatalf("invalidation context deadline = %v, want the signing deadline", source.ctx)
		}
		if _, invalidated := source.state(); len(invalidated) != 0 {
			t.Fatalf("context-aware source also used the context-free path for %#v", invalidated)
		}
	})
	t.Run("server-error-does-not-invalidate", func(t *testing.T) {
		source := &testManagedChatTokenSource{token: validToken}
		signer := newManagedChatSigner(source, &http.Client{Transport: roundTripFunc(func(*http.Request) (*http.Response, error) {
			return &http.Response{
				StatusCode: http.StatusInternalServerError,
				Status:     "500 Internal Server Error",
				Header:     make(http.Header),
				Body:       io.NopCloser(strings.NewReader("failed")),
			}, nil
		})})
		if _, err := signer.SignManagedChat(context.Background(), "room-id", "hello"); err == nil {
			t.Fatal("500 response was accepted")
		}
		if _, invalidated := source.state(); len(invalidated) != 0 {
			t.Fatalf("500 response invalidated %d tokens, want none", len(invalidated))
		}
	})
	t.Run("oversized-response", func(t *testing.T) {
		source := &testManagedChatTokenSource{token: validToken}
		signer := newManagedChatSigner(source, &http.Client{Transport: roundTripFunc(func(*http.Request) (*http.Response, error) {
			return managedChatResponse(strings.Repeat("x", maxManagedChatResponseBytes+1)), nil
		})})
		if _, err := signer.SignManagedChat(context.Background(), "room-id", "hello"); err == nil || !strings.Contains(err.Error(), "too large") {
			t.Fatalf("SignManagedChat() error = %v, want oversized response rejection", err)
		}
	})
	t.Run("malformed-json", func(t *testing.T) {
		source := &testManagedChatTokenSource{token: validToken}
		signer := newManagedChatSigner(source, &http.Client{Transport: roundTripFunc(func(*http.Request) (*http.Response, error) {
			return managedChatResponse("{"), nil
		})})
		if _, err := signer.SignManagedChat(context.Background(), "room-id", "hello"); err == nil {
			t.Fatal("malformed JSON response was accepted")
		}
	})
	t.Run("token-error", func(t *testing.T) {
		source := &testManagedChatTokenSource{err: errors.New("token unavailable")}
		requests := 0
		signer := newManagedChatSigner(source, &http.Client{Transport: roundTripFunc(func(*http.Request) (*http.Response, error) {
			requests++
			return nil, errors.New("unexpected HTTP request")
		})})
		if _, err := signer.SignManagedChat(context.Background(), "room-id", "hello"); err == nil || !strings.Contains(err.Error(), "token unavailable") {
			t.Fatalf("SignManagedChat() error = %v", err)
		}
		if requests != 0 {
			t.Fatalf("%d HTTP requests were made without a token", requests)
		}
	})
	t.Run("nil-token", func(t *testing.T) {
		source := &testManagedChatTokenSource{}
		requests := 0
		signer := newManagedChatSigner(source, &http.Client{Transport: roundTripFunc(func(*http.Request) (*http.Response, error) {
			requests++
			return nil, errors.New("unexpected HTTP request")
		})})
		if _, err := signer.SignManagedChat(context.Background(), "room-id", "hello"); err == nil {
			t.Fatal("nil service token was accepted")
		}
		if requests != 0 {
			t.Fatalf("%d HTTP requests were made without a token", requests)
		}
	})
	t.Run("transport-error", func(t *testing.T) {
		source := &testManagedChatTokenSource{token: validToken}
		failure := errors.New("network unavailable")
		signer := newManagedChatSigner(source, &http.Client{Transport: roundTripFunc(func(*http.Request) (*http.Response, error) {
			return nil, failure
		})})
		if _, err := signer.SignManagedChat(context.Background(), "room-id", "hello"); !errors.Is(err, failure) {
			t.Fatalf("SignManagedChat() error = %v, want transport failure", err)
		}
	})
	t.Run("cancelled-context", func(t *testing.T) {
		source := &testManagedChatTokenSource{token: validToken}
		signer := newManagedChatSigner(source, &http.Client{Transport: roundTripFunc(func(req *http.Request) (*http.Response, error) {
			return nil, req.Context().Err()
		})})
		ctx, cancel := context.WithCancel(context.Background())
		cancel()
		if _, err := signer.SignManagedChat(ctx, "room-id", "hello"); !errors.Is(err, context.Canceled) {
			t.Fatalf("SignManagedChat() error = %v, want context cancellation", err)
		}
	})
	t.Run("empty-inputs", func(t *testing.T) {
		source := &testManagedChatTokenSource{token: validToken}
		signer := newManagedChatSigner(source, &http.Client{Transport: roundTripFunc(func(*http.Request) (*http.Response, error) {
			t.Fatal("HTTP request made for empty input")
			return nil, nil
		})})
		if _, err := signer.SignManagedChat(context.Background(), "", "hello"); err == nil {
			t.Fatal("empty room ID was accepted")
		}
		if _, err := signer.SignManagedChat(context.Background(), "room-id", ""); err == nil {
			t.Fatal("empty message was accepted")
		}
		var nilSigner *managedChatSigner
		if _, err := nilSigner.SignManagedChat(context.Background(), "room-id", "hello"); err == nil {
			t.Fatal("nil signer was accepted")
		}
	})
}

func TestRelayManagedChatAcceptsEmptyRedaction(t *testing.T) {
	source := &testManagedChatTokenSource{token: &service.Token{AuthorizationHeader: "Bearer token"}}
	signer := newManagedChatSigner(source, &http.Client{Transport: managedChatReply(map[string]string{"redactedText": ""})})
	down, up := newFakeDownstream(nil), newFakeUpstream(nil)
	t.Cleanup(func() { _ = down.Close(); _ = up.Close() })
	up.identity = testManagedChatIdentity
	down.useBatchReads = true
	down.batchReads <- batchResult{packets: []packet.Packet{&packet.Text{TextType: packet.TextTypeChat, Message: "hello"}}}
	done := runManagedChatPump(t, down, up, testManagedChatConfig(signer, up.identity))
	testwait.Eventually(t, testwait.DefaultTimeout, "unredacted chat forwarded", func() bool {
		return len(up.flushedBatches()) > 0
	})
	if err := endManagedChatPump(t, down, done); !errors.Is(err, io.EOF) {
		t.Fatal(err)
	}
	got := up.written()
	if len(got) != 1 {
		t.Fatalf("forwarded %d packets, want one signed chat", len(got))
	}
	if chat, ok := got[0].(*packet.Chat); !ok || chat.SignedChat.RedactedText != "" || chat.SignedChat.Signature != "signature" {
		t.Fatalf("unredacted chat = %#v, want a signed packet with no redaction", got[0])
	}
}

func TestCaptureManagedChat(t *testing.T) {
	logs := new(bytes.Buffer)
	logger := slog.New(slog.NewTextHandler(logs, nil))
	tokenSource := &testManagedChatTokenSource{token: &service.Token{AuthorizationHeader: "Bearer token"}}
	client := &http.Client{}
	base := testManagedChatIdentity

	t.Run("disabled", func(t *testing.T) {
		up := newFakeUpstream(nil)
		t.Cleanup(func() { _ = up.Close() })
		up.data = minecraft.GameData{ManagedChatEnabled: false, LevelID: "room-id"}
		up.identity = base
		logs.Reset()
		if got := captureManagedChat(up, tokenSource, client, logger); got != nil {
			t.Fatalf("disabled Managed Chat captured %#v, want nil", got)
		}
		if logs.Len() != 0 {
			t.Fatalf("disabled Managed Chat logged %q", logs.String())
		}
	})
	t.Run("no-account", func(t *testing.T) {
		up := newFakeUpstream(nil)
		t.Cleanup(func() { _ = up.Close() })
		up.data = minecraft.GameData{ManagedChatEnabled: true, LevelID: "room-id"}
		up.identity = base
		logs.Reset()
		cfg := captureManagedChat(up, nil, client, logger)
		if cfg == nil || cfg.enabled != true || cfg.canSign() || cfg.signer != nil {
			t.Fatalf("no-account config = %#v, want enabled without signer", cfg)
		}
		if !strings.Contains(logs.String(), "no_account") {
			t.Fatalf("warning = %q, want no_account", logs.String())
		}
	})
	t.Run("no-room-id", func(t *testing.T) {
		up := newFakeUpstream(nil)
		t.Cleanup(func() { _ = up.Close() })
		up.data = minecraft.GameData{ManagedChatEnabled: true}
		up.identity = base
		logs.Reset()
		cfg := captureManagedChat(up, tokenSource, client, logger)
		if cfg == nil || cfg.enabled != true || cfg.canSign() || cfg.signer != nil {
			t.Fatalf("no-room config = %#v, want enabled without signer", cfg)
		}
		if !strings.Contains(logs.String(), "no_room_id") {
			t.Fatalf("warning = %q, want no_room_id", logs.String())
		}
	})
	t.Run("no-upstream-xuid", func(t *testing.T) {
		up := newFakeUpstream(nil)
		t.Cleanup(func() { _ = up.Close() })
		up.data = minecraft.GameData{ManagedChatEnabled: true, LevelID: "room-id"}
		up.identity = login.IdentityData{DisplayName: "Upstream Player"}
		logs.Reset()
		cfg := captureManagedChat(up, tokenSource, client, logger)
		if cfg == nil || cfg.enabled != true || cfg.canSign() || cfg.signer != nil {
			t.Fatalf("no-xuid config = %#v, want enabled without signer", cfg)
		}
		if !strings.Contains(logs.String(), "no_upstream_xuid") {
			t.Fatalf("warning = %q, want no_upstream_xuid", logs.String())
		}
	})
	t.Run("ready", func(t *testing.T) {
		up := newFakeUpstream(nil)
		t.Cleanup(func() { _ = up.Close() })
		up.data = minecraft.GameData{ManagedChatEnabled: true, LevelID: "room-id"}
		up.identity = base
		logs.Reset()
		cfg := captureManagedChat(up, tokenSource, client, logger)
		if cfg == nil || !cfg.canSign() || cfg.roomID != "room-id" || cfg.identity != base {
			t.Fatalf("ready config = %#v", cfg)
		}
		signer, ok := cfg.signer.(*managedChatSigner)
		if !ok || signer.src != tokenSource || signer.httpClient != client || signer.endpoint != defaultManagedChatEndpoint {
			t.Fatalf("captured signer = %#v", cfg.signer)
		}
		if logs.Len() != 0 {
			t.Fatalf("ready Managed Chat logged %q", logs.String())
		}
	})
	t.Run("wrapped-upstream-hides-gamedata", func(t *testing.T) {
		up := newFakeUpstream(nil)
		t.Cleanup(func() { _ = up.Close() })
		up.data = minecraft.GameData{ManagedChatEnabled: true, LevelID: "room-id"}
		up.identity = base
		wrapped := observeTransfers(up, "", new(TransferState), nil)
		if got := captureManagedChat(wrapped, tokenSource, client, logger); got != nil {
			t.Fatalf("wrapped upstream captured %#v, want nil without GameData", got)
		}
	})
}

func TestPreparedConnectCapturesManagedChatOnlyForAuthenticatedUpstream(t *testing.T) {
	tests := []struct {
		name             string
		signedIn         bool
		offline          bool
		keylessFallback  bool
		managed          bool
		wantManaged      bool
		wantCanSign      bool
		wantReason       string
		wantInitialToken bool
		wantDials        int
	}{
		{name: "signed-in", signedIn: true, managed: true, wantManaged: true, wantCanSign: true, wantInitialToken: true, wantDials: 1},
		{name: "server-disabled", signedIn: true, managed: false, wantManaged: false, wantInitialToken: true, wantDials: 1},
		{name: "signed-out", signedIn: false, managed: true, wantManaged: true, wantCanSign: false, wantReason: "no_account", wantDials: 1},
		{name: "offline-target", signedIn: true, offline: true, managed: true, wantManaged: true, wantCanSign: false, wantReason: "no_account", wantDials: 1},
		{name: "keyless-fallback", signedIn: true, keylessFallback: true, managed: true, wantManaged: true, wantCanSign: false, wantReason: "no_account", wantInitialToken: true, wantDials: 2},
	}
	for _, tt := range tests {
		t.Run(tt.name, func(t *testing.T) {
			var account *authcache.Account
			if tt.signedIn {
				account = authcache.NewAccount(t.Context(), "", oauth2.StaticTokenSource(&oauth2.Token{AccessToken: "unused"}), nil)
				defer account.Close()
			}
			logs := new(bytes.Buffer)
			logger := slog.New(slog.NewTextHandler(logs, nil))
			connections := newPreparedConnections("unused.invalid:19132", account, logger)
			defer connections.shutdown()
			connections.httpClient = &http.Client{}
			loginAccount := account
			if tt.wantCanSign {
				_ = account.Close()
				loginAccount = authcache.NewAccount(t.Context(), "", oauth2.StaticTokenSource(&oauth2.Token{AccessToken: "renewed"}), nil)
				defer loginAccount.Close()
				connections.currentAccount = func() *authcache.Account { return loginAccount }
			}
			connections.resolveTarget = func(context.Context) (*resolvedUpstreamTarget, error) {
				return &resolvedUpstreamTarget{
					address:         "upstream.invalid:19132",
					offline:         tt.offline,
					keylessFallback: tt.keylessFallback,
				}, nil
			}
			connections.captureResourcePackStack = func(upstreamSession, func(*resource.Pack) bool) (*selectedResourcePackStack, error) {
				return nil, nil
			}
			dials := 0
			connections.dialTarget = func(_ context.Context, target *resolvedUpstreamTarget, dialer minecraft.Dialer) (upstreamSession, error) {
				dialer = localHopDialer(target, target.address, dialer, accountTokenSource(connections.joinAccount()))
				dials++
				if dials == 1 && (dialer.TokenSource != nil) != tt.wantInitialToken {
					t.Errorf("first dial token source present = %t, want %t", dialer.TokenSource != nil, tt.wantInitialToken)
				}
				if dials > 1 {
					if dialer.TokenSource != nil {
						t.Error("keyless fallback retained account token source")
					}
					if !tt.keylessFallback {
						t.Fatal("unexpected login retry")
					}
				}
				if tt.keylessFallback && dials == 1 {
					return nil, &localBDSLoginError{err: &minecraft.DisconnectPacketError{Reason: packet.DisconnectReasonHostWithoutKeys}}
				}
				if tt.wantCanSign && dialer.TokenSource != loginAccount {
					t.Fatal("login did not use the renewed account")
				}
				connections.currentAccount = func() *authcache.Account { return nil }
				up := newFakeUpstream(nil)
				t.Cleanup(func() { _ = up.Close() })
				up.data = minecraft.GameData{ManagedChatEnabled: tt.managed, LevelID: "room-id"}
				up.identity = testManagedChatIdentity
				return up, nil
			}
			prepared, err := connections.connect(t.Context(), dialerTestDownstream{protocol: minecraft.DefaultProtocol})
			if err != nil {
				t.Fatalf("connect() error = %v", err)
			}
			defer func() { _ = prepared.close() }()
			if dials != tt.wantDials {
				t.Fatalf("dials = %d, want %d", dials, tt.wantDials)
			}
			if !tt.wantManaged {
				if prepared.managedChat != nil {
					t.Fatalf("disabled Managed Chat prepared %#v, want nil", prepared.managedChat)
				}
				return
			}
			if prepared.managedChat == nil || prepared.managedChat.enabled != true {
				t.Fatalf("prepared Managed Chat = %#v, want enabled config", prepared.managedChat)
			}
			if prepared.managedChat.canSign() != tt.wantCanSign {
				t.Fatalf("prepared Managed Chat canSign = %t, want %t (config %#v)", prepared.managedChat.canSign(), tt.wantCanSign, prepared.managedChat)
			}
			if tt.wantCanSign && prepared.managedChat.signer.(*managedChatSigner).src != loginAccount {
				t.Fatal("chat signer lost the account that authenticated the join")
			}
			if tt.wantReason == "" {
				if logs.Len() != 0 {
					t.Fatalf("unexpected log output %q", logs.String())
				}
			} else if !strings.Contains(logs.String(), tt.wantReason) {
				t.Fatalf("log output = %q, want reason %q", logs.String(), tt.wantReason)
			}
		})
	}
}

// A keyless retry that transfers before login restores the account on the remote hop,
// so the connection that succeeds still signs outbound chat.
func TestPreparedConnectSignsManagedChatAfterKeylessRetryTransfer(t *testing.T) {
	account := authcache.NewAccount(t.Context(), "", oauth2.StaticTokenSource(&oauth2.Token{AccessToken: "unused"}), nil)
	defer account.Close()
	logs := new(bytes.Buffer)
	logger := slog.New(slog.NewTextHandler(logs, nil))
	connections := newPreparedConnections("unused.invalid:19132", account, logger)
	defer connections.shutdown()
	connections.httpClient = &http.Client{}
	connections.resolveTarget = func(context.Context) (*resolvedUpstreamTarget, error) {
		return &resolvedUpstreamTarget{address: "upstream.invalid:19132", keylessFallback: true}, nil
	}
	connections.captureResourcePackStack = func(upstreamSession, func(*resource.Pack) bool) (*selectedResourcePackStack, error) {
		return nil, nil
	}
	renewed := authcache.NewAccount(t.Context(), "", oauth2.StaticTokenSource(&oauth2.Token{AccessToken: "renewed"}), nil)
	defer renewed.Close()
	attempts := 0
	connections.dialTarget = func(ctx context.Context, target *resolvedUpstreamTarget, dialer minecraft.Dialer) (upstreamSession, error) {
		attempts++
		if attempts == 1 {
			return nil, &localBDSLoginError{err: &minecraft.DisconnectPacketError{Reason: packet.DisconnectReasonHostWithoutKeys}}
		}
		return dialFollowingTransfers(ctx, target.address, logger, func(_ context.Context, address string) (upstreamSession, error) {
			attempt := localHopDialer(target, address, dialer, accountTokenSource(connections.joinAccount()))
			if address == target.address {
				if attempt.TokenSource != nil {
					t.Error("the local retry retained the account token source")
				}
				connections.currentAccount = func() *authcache.Account { return renewed }
				return nil, &minecraft.TransferError{Address: "remote.example", Port: 19132}
			}
			if attempt.TokenSource != renewed {
				t.Fatal("the transferred hop did not restore the account")
			}
			connections.currentAccount = func() *authcache.Account { return nil }
			up := newFakeUpstream(nil)
			t.Cleanup(func() { _ = up.Close() })
			up.data = minecraft.GameData{ManagedChatEnabled: true, LevelID: "room-id"}
			up.identity = testManagedChatIdentity
			return up, nil
		})
	}
	prepared, err := connections.connect(t.Context(), dialerTestDownstream{protocol: minecraft.DefaultProtocol})
	if err != nil {
		t.Fatalf("connect() error = %v", err)
	}
	defer func() { _ = prepared.close() }()
	if attempts != 2 {
		t.Fatalf("dial attempts = %d, want the local keyless retry", attempts)
	}
	if prepared.managedChat == nil || !prepared.managedChat.canSign() {
		t.Fatalf("prepared Managed Chat = %#v, want a signer for the restored account", prepared.managedChat)
	}
	if prepared.managedChat.signer.(*managedChatSigner).src != renewed {
		t.Fatal("chat signer lost the account that authenticated the transfer")
	}
}

func TestRelayManagedChatSignsOutboundChat(t *testing.T) {
	down, up := newFakeDownstream(nil), newFakeUpstream(nil)
	t.Cleanup(func() { _ = down.Close(); _ = up.Close() })
	up.identity = testManagedChatIdentity
	signer := &testManagedChatSigner{}
	cfg := testManagedChatConfig(signer, testManagedChatIdentity)
	original := &packet.Text{TextType: packet.TextTypeChat, SourceName: "Local Player", XUID: "9999", Message: "hello"}
	before := encodeTestPacket(original)
	nonChat := &packet.NetworkStackLatency{Timestamp: 7}
	down.useBatchReads = true
	down.batchReads <- batchResult{packets: []packet.Packet{original, nonChat}}

	done := runManagedChatPump(t, down, up, cfg)
	testwait.Eventually(t, testwait.DefaultTimeout, "signed chat forwarded before the source ended", func() bool {
		return managedChatPackets(up.flushedBatches()) == 1
	})
	if err := endManagedChatPump(t, down, done); !errors.Is(err, io.EOF) {
		t.Fatalf("pumpPacketsWithManagedChat() error = %v, want EOF", err)
	}
	calls := signer.recorded()
	if len(calls) != 1 || calls[0].roomID != "room-id" || calls[0].message != "hello" {
		t.Fatalf("sign calls = %#v", calls)
	}
	batches := up.flushedBatches()
	if len(batches) != 2 {
		t.Fatalf("forwarded batches = %#v, want a non-chat batch and a signed chat batch", batches)
	}
	if len(batches[0]) != 1 || batches[0][0] != nonChat {
		t.Fatalf("non-chat batch = %#v, want only the original latency packet", batches[0])
	}
	chat, ok := batches[1][0].(*packet.Chat)
	if !ok || len(batches[1]) != 1 {
		t.Fatalf("chat batch = %#v, want one packet.Chat", batches[1])
	}
	if chat.SignedChat != testSignedChat("hello", testManagedChatIdentity.XUID) {
		t.Fatalf("signed chat = %#v, want upstream-signed fields", chat.SignedChat)
	}
	if _, set := chat.RoomID.Value(); set {
		t.Fatalf("signed chat RoomID = %#v, want absent default room", chat.RoomID)
	}
	if _, set := chat.Formatting.Value(); set {
		t.Fatalf("signed chat Formatting = %#v, want absent", chat.Formatting)
	}
	if !bytes.Equal(before, encodeTestPacket(original)) || original.SourceName != "Local Player" || original.XUID != "9999" {
		t.Fatal("the relay mutated the received chat packet")
	}
}

func TestRelayManagedChatDecodesChatTextWithoutDisplayName(t *testing.T) {
	down, up := newFakeDownstream(nil), newFakeUpstream(nil)
	t.Cleanup(func() { _ = down.Close(); _ = up.Close() })
	identity := login.IdentityData{XUID: "2535"}
	up.identity = identity
	signer := &testManagedChatSigner{}
	cfg := testManagedChatConfig(signer, identity)
	original := &packet.Text{TextType: packet.TextTypeChat, SourceName: "Local Player", XUID: "9999", Message: "hello"}
	down.useBatchReads = true
	down.batchReads <- batchResult{packets: []packet.Packet{original}}

	done := runManagedChatPump(t, down, up, cfg)
	testwait.Eventually(t, testwait.DefaultTimeout, "signed chat forwarded before the source ended", func() bool {
		return managedChatPackets(up.flushedBatches()) == 1
	})
	if err := endManagedChatPump(t, down, done); !errors.Is(err, io.EOF) {
		t.Fatalf("pumpPacketsWithManagedChat() error = %v, want EOF", err)
	}
	if calls := signer.recorded(); len(calls) != 1 || calls[0].message != "hello" {
		t.Fatalf("sign calls = %#v, want one call for the decoded Text chat", calls)
	}
	batches := up.flushedBatches()
	if len(batches) != 1 || len(batches[0]) != 1 {
		t.Fatalf("forwarded batches = %#v", batches)
	}
	if chat, ok := batches[0][0].(*packet.Chat); !ok || chat.SignedChat != testSignedChat("hello", identity.XUID) {
		t.Fatalf("forwarded chat = %#v, want signed packet.Chat", batches[0][0])
	}
}

func TestRelayManagedChatSigningDoesNotBlockForwarding(t *testing.T) {
	down, up := newFakeDownstream(nil), newFakeUpstream(nil)
	up.identity = testManagedChatIdentity
	started := make(chan struct{})
	release := make(chan struct{})
	var startedOnce sync.Once
	var releaseOnce sync.Once
	releaseSigner := func() { releaseOnce.Do(func() { close(release) }) }
	signer := &testManagedChatSigner{sign: func(ctx context.Context, _ string, message string) (protocol.SignedChat, error) {
		startedOnce.Do(func() { close(started) })
		select {
		case <-release:
			return testSignedChat(message, testManagedChatIdentity.XUID), nil
		case <-ctx.Done():
			return protocol.SignedChat{}, ctx.Err()
		}
	}}
	cfg := testManagedChatConfig(signer, testManagedChatIdentity)
	chat := &packet.Text{TextType: packet.TextTypeChat, SourceName: "Local Player", XUID: "9999", Message: "hello"}
	down.useBatchReads = true
	down.batchReads <- batchResult{packets: []packet.Packet{chat}}
	done := make(chan error, 1)
	finished := make(chan struct{})
	go func() {
		defer close(finished)
		done <- pumpPacketsWithManagedChat(context.Background(), nil, down, up, true, cfg)
	}()
	t.Cleanup(func() {
		releaseSigner()
		_ = down.Close()
		_ = up.Close()
		select {
		case <-finished:
		case <-time.After(5 * time.Second):
			t.Error("managed chat pump did not stop during cleanup")
		}
	})
	select {
	case <-started:
	case <-time.After(5 * time.Second):
		t.Fatal("signer never started")
	}
	next := &packet.NetworkStackLatency{Timestamp: 42}
	down.batchReads <- batchResult{packets: []packet.Packet{next}}
	testwait.Eventually(t, testwait.DefaultTimeout, "the later batch forwarded while signing is blocked", func() bool {
		batches := up.flushedBatches()
		return len(batches) == 1 && len(batches[0]) == 1 && batches[0][0] == next
	})
	if batches := up.flushedBatches(); managedChatPackets(batches) != 0 {
		t.Fatalf("signed chat arrived before signing completed: %#v", batches)
	}
	releaseSigner()
	testwait.Eventually(t, testwait.DefaultTimeout, "signed chat delivered without another source batch", func() bool {
		batches := up.flushedBatches()
		return len(batches) == 2 && len(batches[1]) == 1 && batches[1][0].ID() == packet.IDChat
	})
	batches := up.flushedBatches()
	if chatBatch, ok := batches[1][0].(*packet.Chat); !ok || chatBatch.SignedChat.MessageID != "message-hello" {
		t.Fatalf("signed chat batch = %#v", batches[1])
	}
	if managedChatPackets(batches) != 1 {
		t.Fatalf("signed chat count = %d, want 1", managedChatPackets(batches))
	}
	down.batchReads <- batchResult{err: io.EOF}
	select {
	case err := <-done:
		if !errors.Is(err, io.EOF) {
			t.Fatalf("pumpPacketsWithManagedChat() error = %v, want EOF", err)
		}
	case <-time.After(5 * time.Second):
		t.Fatal("pump did not stop after EOF")
	}
}

func managedChatPackets(batches [][]packet.Packet) int {
	count := 0
	for _, batch := range batches {
		for _, value := range batch {
			if _, ok := value.(*packet.Chat); ok {
				count++
			}
		}
	}
	return count
}

func TestRelayManagedChatTerminalErrorCancelsPendingSigning(t *testing.T) {
	down, up := newFakeDownstream(nil), newFakeUpstream(nil)
	t.Cleanup(func() { _ = down.Close(); _ = up.Close() })
	up.identity = testManagedChatIdentity
	started := make(chan struct{})
	var startedOnce sync.Once
	signer := &testManagedChatSigner{sign: func(ctx context.Context, _ string, _ string) (protocol.SignedChat, error) {
		startedOnce.Do(func() { close(started) })
		<-ctx.Done()
		return protocol.SignedChat{}, ctx.Err()
	}}
	cfg := testManagedChatConfig(signer, testManagedChatIdentity)
	chat := &packet.Text{TextType: packet.TextTypeChat, SourceName: "Local Player", XUID: "9999", Message: "hello"}
	down.useBatchReads = true
	down.batchReads <- batchResult{packets: []packet.Packet{chat}}

	done := runManagedChatPump(t, down, up, cfg)
	select {
	case <-started:
	case <-time.After(5 * time.Second):
		t.Fatal("signer never started")
	}
	if err := endManagedChatPump(t, down, done); !errors.Is(err, io.EOF) {
		t.Fatalf("pumpPacketsWithManagedChat() error = %v, want EOF", err)
	}
	if batches := up.flushedBatches(); len(batches) != 0 {
		t.Fatalf("terminal source error still forwarded %#v, want signing cancelled", batches)
	}
}

func TestDrainManagedChatFlushesCompletedOutcomes(t *testing.T) {
	up := newFakeUpstream(nil)
	t.Cleanup(func() { _ = up.Close() })
	queue := newManagedChatQueue(context.Background(), testManagedChatConfig(&testManagedChatSigner{}, testManagedChatIdentity))
	reader := &packetReader{destination: up}
	queue.enqueue(&packet.Text{TextType: packet.TextTypeChat, SourceName: "Local Player", XUID: "9999", Message: "hello"})
	select {
	case <-queue.ready:
	case <-time.After(5 * time.Second):
		t.Fatal("signing outcome never became ready")
	}
	if err := drainManagedChat(queue, reader, true); err != nil {
		t.Fatalf("drainManagedChat() error = %v", err)
	}
	queue.close()
	queue.close() // closing twice must not block or panic
	batches := up.flushedBatches()
	if len(batches) != 1 || len(batches[0]) != 1 {
		t.Fatalf("flushed batches = %#v, want one completed signed chat", batches)
	}
	if chat, ok := batches[0][0].(*packet.Chat); !ok || chat.SignedChat != testSignedChat("hello", testManagedChatIdentity.XUID) {
		t.Fatalf("flushed chat = %#v, want the completed signature", batches[0][0])
	}
}

func TestRelayManagedChatSignsQueuedChatInOrder(t *testing.T) {
	down, up := newFakeDownstream(nil), newFakeUpstream(nil)
	t.Cleanup(func() { _ = down.Close(); _ = up.Close() })
	up.identity = testManagedChatIdentity
	signer := &testManagedChatSigner{}
	cfg := testManagedChatConfig(signer, testManagedChatIdentity)
	messages := []string{"first", "second", "third"}
	originals := make([]*packet.Text, len(messages))
	before := make([][]byte, len(messages))
	for i, message := range messages {
		originals[i] = &packet.Text{TextType: packet.TextTypeChat, SourceName: "Local Player", XUID: "9999", Message: message}
		before[i] = encodeTestPacket(originals[i])
	}
	down.useBatchReads = true
	down.batchReads <- batchResult{packets: []packet.Packet{originals[0], originals[1]}}
	down.batchReads <- batchResult{packets: []packet.Packet{originals[2]}}

	done := runManagedChatPump(t, down, up, cfg)
	testwait.Eventually(t, testwait.DefaultTimeout, "every queued chat signed before the source ended", func() bool {
		return managedChatPackets(up.flushedBatches()) == len(messages)
	})
	if err := endManagedChatPump(t, down, done); !errors.Is(err, io.EOF) {
		t.Fatalf("pumpPacketsWithManagedChat() error = %v, want EOF", err)
	}
	calls := signer.recorded()
	if len(calls) != len(messages) {
		t.Fatalf("sign calls = %#v, want %d", calls, len(messages))
	}
	batches := up.flushedBatches()
	var chats []*packet.Chat
	for i, batch := range batches {
		for _, value := range batch {
			chat, ok := value.(*packet.Chat)
			if !ok {
				t.Fatalf("batch %d contained %T, want only signed chats", i, value)
			}
			chats = append(chats, chat)
		}
	}
	if len(chats) != len(messages) {
		t.Fatalf("signed chat count = %d, want %d; batches = %#v", len(chats), len(messages), batches)
	}
	for i, message := range messages {
		if calls[i].message != message || calls[i].roomID != "room-id" {
			t.Fatalf("sign call %d = %#v, want message %q", i, calls[i], message)
		}
		if chats[i].SignedChat != testSignedChat(message, testManagedChatIdentity.XUID) {
			t.Fatalf("chat %d = %#v, want signed %q", i, chats[i].SignedChat, message)
		}
		if !bytes.Equal(before[i], encodeTestPacket(originals[i])) {
			t.Fatalf("received chat %d was mutated", i)
		}
	}
}

// A ready signature stays ahead of fallback text even when the pump has yet to flush it.
func TestManagedChatOverflowKeepsCompletedSignature(t *testing.T) {
	up := newFakeUpstream(nil)
	defer up.Close()
	signer := &testManagedChatSigner{sign: func(ctx context.Context, _ string, message string) (protocol.SignedChat, error) {
		if message != "first" {
			<-ctx.Done()
			return protocol.SignedChat{}, ctx.Err()
		}
		return testSignedChat(message, testManagedChatIdentity.XUID), nil
	}}
	queue := newManagedChatQueue(t.Context(), testManagedChatConfig(signer, testManagedChatIdentity))
	defer queue.close()
	queue.enqueue(&packet.Text{TextType: packet.TextTypeChat, Message: "first"})
	select {
	case <-queue.ready:
	case <-time.After(testwait.DefaultTimeout):
		t.Fatal("first signature never completed")
	}
	for i := range maxPendingManagedChat {
		text := &packet.Text{TextType: packet.TextTypeChat, Message: strconv.Itoa(i)}
		if err := queue.write(up, queue.enqueue(text)); err != nil {
			t.Fatal(err)
		}
	}
	got := up.written()
	if len(got) != maxPendingManagedChat+1 {
		t.Fatalf("overflow delivered %d packets", len(got))
	}
	if chat, ok := got[0].(*packet.Chat); !ok || chat.SignedChat != testSignedChat("first", testManagedChatIdentity.XUID) {
		t.Fatalf("overflow lost the ready signature: %#v", got[0])
	}
}

// A stalled signer cannot hold up movement or let a later fallback overtake its backlog.
func TestRelayManagedChatOverloadPreservesOrder(t *testing.T) {
	down, up := newFakeDownstream(nil), newFakeUpstream(nil)
	t.Cleanup(func() { _ = down.Close(); _ = up.Close() })
	down.useBatchReads = true
	up.identity = testManagedChatIdentity
	started := make(chan struct{})
	signer := &testManagedChatSigner{sign: func(ctx context.Context, _ string, message string) (protocol.SignedChat, error) {
		if message == "0" {
			close(started)
			<-ctx.Done()
		}
		return testSignedChat(message, up.identity.XUID), nil
	}}
	done := runManagedChatPump(t, down, up, testManagedChatConfig(signer, up.identity))
	chat := func(i int) *packet.Text {
		return &packet.Text{TextType: packet.TextTypeChat, Message: strconv.Itoa(i), SourceName: "local", XUID: "9999"}
	}
	down.batchReads <- batchResult{packets: []packet.Packet{chat(0)}}
	select {
	case <-started:
	case <-time.After(testwait.DefaultTimeout):
		t.Fatal("signer did not start")
	}
	var batch []packet.Packet
	for i := 1; i <= maxPendingManagedChat; i++ {
		batch = append(batch, chat(i))
	}
	move := &packet.MovePlayer{EntityRuntimeID: 42}
	down.batchReads <- batchResult{packets: append(batch, move)}
	testwait.Eventually(t, testwait.DefaultTimeout, "movement forwarded during overload", func() bool {
		return len(up.flushedBatches()) != 0
	})
	got := up.flushedBatches()
	if len(got) != 1 || len(got[0]) != maxPendingManagedChat+2 || got[0][len(got[0])-1] != move {
		t.Fatalf("expected the backlog and movement together, got %d packets in %d batches", len(up.written()), len(got))
	}
	for i, value := range got[0][:maxPendingManagedChat+1] {
		text, ok := value.(*packet.Text)
		if !ok || text.Message != strconv.Itoa(i) || text.SourceName != up.identity.DisplayName || text.XUID != up.identity.XUID {
			t.Fatalf("fallback %d = %#v, want normalized text in FIFO order", i, value)
		}
	}
	down.batchReads <- batchResult{packets: []packet.Packet{chat(maxPendingManagedChat + 1)}}
	testwait.Eventually(t, testwait.DefaultTimeout, "signing resumed", func() bool {
		return managedChatPackets(up.flushedBatches()) > 0
	})
	if err := endManagedChatPump(t, down, done); !errors.Is(err, io.EOF) {
		t.Fatal(err)
	}
	written := up.written()
	last, ok := written[len(written)-1].(*packet.Chat)
	if !ok || last.SignedChat != testSignedChat(strconv.Itoa(maxPendingManagedChat+1), up.identity.XUID) || len(written) != maxPendingManagedChat+3 {
		t.Fatal("the cancelled signature was delivered or signing did not resume")
	}
}

func TestRelayManagedChatFallsBackToLegacyTextOnSigningFailure(t *testing.T) {
	tests := []struct {
		name string
		sign func(context.Context, string, string) (protocol.SignedChat, error)
	}{
		{name: "signer-error", sign: func(context.Context, string, string) (protocol.SignedChat, error) {
			return protocol.SignedChat{}, errors.New("sign service unavailable")
		}},
		{name: "incomplete-signature", sign: func(context.Context, string, string) (protocol.SignedChat, error) {
			signed := testSignedChat("hello", testManagedChatIdentity.XUID)
			signed.Signature = ""
			return signed, nil
		}},
		{name: "sender-mismatch", sign: func(context.Context, string, string) (protocol.SignedChat, error) {
			return testSignedChat("hello", "other-xuid"), nil
		}},
	}
	for _, tt := range tests {
		t.Run(tt.name, func(t *testing.T) {
			down, up := newFakeDownstream(nil), newFakeUpstream(nil)
			t.Cleanup(func() { _ = down.Close(); _ = up.Close() })
			up.identity = testManagedChatIdentity
			logs := new(bytes.Buffer)
			logger := slog.New(slog.NewTextHandler(logs, nil))
			signer := &testManagedChatSigner{sign: tt.sign}
			cfg := testManagedChatConfig(signer, testManagedChatIdentity)
			cfg.logger = logger
			original := &packet.Text{TextType: packet.TextTypeChat, SourceName: "Local Player", XUID: "9999", Message: "hello"}
			before := encodeTestPacket(original)
			down.useBatchReads = true
			down.batchReads <- batchResult{packets: []packet.Packet{original}}

			done := runManagedChatPump(t, down, up, cfg)
			testwait.Eventually(t, testwait.DefaultTimeout, "fallback chat forwarded before the source ended", func() bool {
				return len(up.flushedBatches()) == 1
			})
			if err := endManagedChatPump(t, down, done); !errors.Is(err, io.EOF) {
				t.Fatalf("pumpPacketsWithManagedChat() error = %v, want EOF", err)
			}
			batches := up.flushedBatches()
			if len(batches) != 1 || len(batches[0]) != 1 {
				t.Fatalf("batches = %#v, want one legacy chat batch", batches)
			}
			text, ok := batches[0][0].(*packet.Text)
			if !ok {
				t.Fatalf("fallback packet = %T, want *packet.Text", batches[0][0])
			}
			if text.TextType != packet.TextTypeChat || text.Message != "hello" || text.SourceName != testManagedChatIdentity.DisplayName || text.XUID != testManagedChatIdentity.XUID {
				t.Fatalf("fallback chat = %#v, want normalized legacy Text", text)
			}
			if !bytes.Equal(before, encodeTestPacket(original)) {
				t.Fatal("the relay mutated the received fallback chat packet")
			}
			if calls := signer.recorded(); len(calls) != 1 || calls[0].message != "hello" {
				t.Fatalf("sign calls = %#v", calls)
			}
			if !strings.Contains(logs.String(), "outbound chat signing failed") {
				t.Fatalf("logs = %q, want signing failure warning", logs.String())
			}
		})
	}
}

func TestRelayManagedChatUnavailableFallsBackToLegacyText(t *testing.T) {
	tests := []struct {
		name       string
		enabled    bool
		signedIn   bool
		roomID     string
		identity   login.IdentityData
		wantReason string
	}{
		{name: "disabled", enabled: false, signedIn: true, roomID: "room-id", identity: testManagedChatIdentity},
		{name: "no-account", enabled: true, signedIn: false, roomID: "room-id", identity: testManagedChatIdentity, wantReason: "no_account"},
		{name: "no-room-id", enabled: true, signedIn: true, roomID: "", identity: testManagedChatIdentity, wantReason: "no_room_id"},
		{name: "no-upstream-xuid", enabled: true, signedIn: true, roomID: "room-id", identity: login.IdentityData{DisplayName: "Upstream Player"}, wantReason: "no_upstream_xuid"},
	}
	for _, tt := range tests {
		t.Run(tt.name, func(t *testing.T) {
			down, up := newFakeDownstream(nil), newFakeUpstream(nil)
			t.Cleanup(func() { _ = down.Close(); _ = up.Close() })
			up.data = minecraft.GameData{ManagedChatEnabled: tt.enabled, LevelID: tt.roomID}
			up.identity = tt.identity
			var tokens service.TokenSource
			if tt.signedIn {
				tokens = &testManagedChatTokenSource{token: &service.Token{AuthorizationHeader: "Bearer token"}}
			}
			logs := new(bytes.Buffer)
			cfg := captureManagedChat(up, tokens, nil, slog.New(slog.NewTextHandler(logs, nil)))
			if tt.enabled {
				if cfg == nil || cfg.enabled != true || cfg.canSign() {
					t.Fatalf("captured config = %#v, want enabled without signing", cfg)
				}
			} else if cfg != nil {
				t.Fatalf("disabled Managed Chat captured %#v, want nil", cfg)
			}
			if tt.wantReason != "" && !strings.Contains(logs.String(), tt.wantReason) {
				t.Fatalf("warning = %q, want %q", logs.String(), tt.wantReason)
			}
			original := &packet.Text{TextType: packet.TextTypeChat, SourceName: "Local Player", XUID: "9999", Message: "hello"}
			before := encodeTestPacket(original)
			down.useBatchReads = true
			down.batchReads <- batchResult{packets: []packet.Packet{original}}
			down.batchReads <- batchResult{err: io.EOF}
			if err := pumpPacketsWithManagedChat(context.Background(), nil, down, up, true, cfg); !errors.Is(err, io.EOF) {
				t.Fatalf("pumpPacketsWithManagedChat() error = %v, want EOF", err)
			}
			batches := up.flushedBatches()
			if len(batches) != 1 || len(batches[0]) != 1 {
				t.Fatalf("batches = %#v, want one legacy chat batch", batches)
			}
			text, ok := batches[0][0].(*packet.Text)
			if !ok {
				t.Fatalf("fallback packet = %T, want *packet.Text", batches[0][0])
			}
			if text.TextType != packet.TextTypeChat || text.Message != "hello" || text.SourceName != tt.identity.DisplayName || text.XUID != tt.identity.XUID {
				t.Fatalf("fallback chat = %#v, want normalized legacy Text for identity %#v", text, tt.identity)
			}
			if !bytes.Equal(before, encodeTestPacket(original)) {
				t.Fatal("the relay mutated the received fallback chat packet")
			}
		})
	}
}

func TestRelayManagedChatLeavesNonChatPacketsUnchanged(t *testing.T) {
	down, up := newFakeDownstream(nil), newFakeUpstream(nil)
	t.Cleanup(func() { _ = down.Close(); _ = up.Close() })
	up.identity = testManagedChatIdentity
	signer := &testManagedChatSigner{}
	cfg := testManagedChatConfig(signer, testManagedChatIdentity)
	nonChatText := &packet.Text{TextType: packet.TextTypeTranslation, NeedsTranslation: true, Message: "%chat.type.text", Parameters: []string{"a", "b"}}
	latency := &packet.NetworkStackLatency{Timestamp: 7}
	down.useBatchReads = true
	down.batchReads <- batchResult{packets: []packet.Packet{nonChatText, latency}}
	down.batchReads <- batchResult{err: io.EOF}
	if err := pumpPacketsWithManagedChat(context.Background(), nil, down, up, true, cfg); !errors.Is(err, io.EOF) {
		t.Fatalf("pumpPacketsWithManagedChat() error = %v, want EOF", err)
	}
	if calls := signer.recorded(); len(calls) != 0 {
		t.Fatalf("non-chat packets triggered signer calls: %#v", calls)
	}
	batches := up.flushedBatches()
	if len(batches) != 1 || len(batches[0]) != 2 {
		t.Fatalf("batches = %#v, want one batch with the two non-chat packets", batches)
	}
	if got, ok := batches[0][0].(*packet.Text); !ok || got.TextType != nonChatText.TextType || got.Message != nonChatText.Message || len(got.Parameters) != 2 {
		t.Fatalf("forwarded non-chat text = %#v", batches[0][0])
	}
	if got, ok := batches[0][1].(*packet.NetworkStackLatency); !ok || got != latency {
		t.Fatalf("forwarded latency = %#v", batches[0][1])
	}
}

type failingManagedChatWriteSink struct {
	*fakeUpstream
	writeErr error
}

func (s *failingManagedChatWriteSink) WritePacket(value packet.Packet) error {
	if s.writeErr != nil {
		return s.writeErr
	}
	return s.fakeUpstream.WritePacket(value)
}

func TestRelayManagedChatOutcomeErrorsAreAttributedToUpstream(t *testing.T) {
	for _, operation := range []string{"write", "flush"} {
		t.Run(operation, func(t *testing.T) {
			down := newFakeDownstream(nil)
			t.Cleanup(func() { _ = down.Close() })
			failure := &minecraft.DisconnectPacketError{Message: "injected managed chat " + operation}
			base := newFakeUpstream(nil)
			t.Cleanup(func() { _ = base.Close() })
			base.identity = testManagedChatIdentity
			var sink packetSession = base
			if operation == "write" {
				sink = &failingManagedChatWriteSink{fakeUpstream: base, writeErr: failure}
			} else {
				base.flushErr = failure
			}
			cfg := testManagedChatConfig(&testManagedChatSigner{}, testManagedChatIdentity)
			original := &packet.Text{TextType: packet.TextTypeChat, SourceName: "Local Player", XUID: "9999", Message: "hello"}
			down.useBatchReads = true
			down.batchReads <- batchResult{packets: []packet.Packet{original}}
			err := pumpPacketsWithManagedChat(context.Background(), nil, down, sink, true, cfg)
			if !errors.Is(err, failure) {
				t.Fatalf("pumpPacketsWithManagedChat() error = %v, want injected failure", err)
			}
			var attributed *upstreamRelayDisconnect
			if !errors.As(err, &attributed) {
				t.Fatalf("pump error = %v, want upstream relay attribution", err)
			}
		})
	}
}

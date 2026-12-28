package authflow

import (
	"bytes"
	"context"
	"encoding/json"
	"errors"
	"io"
	"net/http"
	"net/http/httptest"
	"net/url"
	"path/filepath"
	"strings"
	"testing"
	"time"

	"github.com/hashimthearab/rust-mcbe/core/authcache"
	"golang.org/x/oauth2"
)

// webClient answers the published sign-in page as the client's window would.
type webClient struct {
	bytes.Buffer
	answers *io.PipeWriter
	answer  func(state string) string
	page    url.Values
}

func (c *webClient) Write(line []byte) (int, error) {
	var got event
	if json.Unmarshal(line, &got) == nil && got.Kind == "web_sign_in" {
		page, _ := url.Parse(got.AuthorizeURL)
		c.page = page.Query()
		go func() {
			_, _ = io.WriteString(c.answers, c.answer(c.page.Get("state")))
			_ = c.answers.Close()
		}()
	}
	return c.Buffer.Write(line)
}

func redirectAnswer(redirect string) string {
	line, _ := json.Marshal(webAnswer{Version: 1, RedirectURL: redirect})
	return string(line) + "\n"
}

const testRedirect = "ms-xal-0000000048183522://auth"

type exchangeFunc = func(context.Context, string, ...oauth2.AuthCodeOption) (*oauth2.Token, error)

func runWeb(t *testing.T, answer func(state string) string, exchange exchangeFunc) (*webClient, error) {
	t.Helper()
	reader, writer := io.Pipe()
	client := &webClient{answers: writer, answer: answer}
	err := Run(t.Context(), Config{
		Path: filepath.Join(t.TempDir(), "token.json"), Writer: client, WebAnswers: reader, WebExchange: exchange,
		DeviceAuth: func(context.Context) (*oauth2.DeviceAuthResponse, error) {
			return &oauth2.DeviceAuthResponse{VerificationURI: "https://login.example.test/device", UserCode: "ABCD-1234"}, nil
		},
		DeviceToken: func(context.Context, *oauth2.DeviceAuthResponse) (*oauth2.Token, error) {
			return validToken("access", "refresh"), nil
		},
		Refresh: staticRefresh,
	})
	return client, err
}

func eventKinds(events []event) string {
	var kinds []string
	for _, event := range events {
		kinds = append(kinds, event.Kind)
	}
	return strings.Join(kinds, " ")
}

func TestWebSignInRedeemsTheRedirectWithoutLeakingIt(t *testing.T) {
	client, err := runWeb(t, func(state string) string {
		return redirectAnswer(testRedirect + "/?code=code-sentinel&state=" + state)
	}, func(_ context.Context, code string, _ ...oauth2.AuthCodeOption) (*oauth2.Token, error) {
		if code != "code-sentinel" {
			t.Errorf("exchanged code = %q", code)
		}
		return validToken("access-sentinel", "refresh-sentinel"), nil
	})
	if err != nil {
		t.Fatal(err)
	}
	if strings.Contains(client.String(), "sentinel") {
		t.Fatal("event stream leaked a credential")
	}
	events := decodeEvents(t, client.Bytes())
	if got := eventKinds(events); got != "checking_cache web_sign_in authenticated" {
		t.Fatalf("events = %s", got)
	}
	if events[1].RedirectURI != testRedirect || events[2].Method != "web" {
		t.Fatalf("events = %#v", events)
	}
	for key, want := range map[string]string{
		"response_type": "code", "redirect_uri": testRedirect, "scope": liveScope, "code_challenge_method": "S256",
	} {
		if got := client.page.Get(key); got != want {
			t.Errorf("page %s = %q, want %q", key, got, want)
		}
	}
}

// The production exchange must send the verifier matching the page's challenge and its redirect.
func TestWebExchangeSendsMatchingVerifierAndRedirect(t *testing.T) {
	var form url.Values
	server := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		_ = r.ParseForm()
		form = r.PostForm
		w.Header().Set("Content-Type", "application/json")
		_, _ = io.WriteString(w, `{"access_token":"access","refresh_token":"refresh","expires_in":3600,"token_type":"bearer"}`)
	}))
	defer server.Close()
	target, _ := url.Parse(server.URL)
	ctx := context.WithValue(t.Context(), oauth2.HTTPClient, &http.Client{Transport: rewriteTransport{target}})

	reader, writer := io.Pipe()
	var page url.Values
	token, err := webFlow{answers: reader}.request(ctx, func(authorizeURL, redirectURI string) error {
		parsed, _ := url.Parse(authorizeURL)
		page = parsed.Query()
		go func() {
			_, _ = io.WriteString(writer, redirectAnswer(redirectURI+"?code=the-code&state="+page.Get("state")))
		}()
		return nil
	})
	if err != nil || token.RefreshToken != "refresh" {
		t.Fatalf("token = %v, error = %v", token, err)
	}
	if form.Get("code") != "the-code" || form.Get("redirect_uri") != testRedirect ||
		oauth2.S256ChallengeFromVerifier(form.Get("code_verifier")) != page.Get("code_challenge") {
		t.Fatal("exchange does not match the authorization request")
	}
}

type rewriteTransport struct{ target *url.URL }

func (t rewriteTransport) RoundTrip(request *http.Request) (*http.Response, error) {
	request = request.Clone(request.Context())
	request.URL.Scheme, request.URL.Host = t.target.Scheme, t.target.Host
	return http.DefaultTransport.RoundTrip(request)
}

func TestWebSignInFallsBackToTheDeviceCode(t *testing.T) {
	client, err := runWeb(t, func(string) string { return `{"v":1,"use_code":true}` + "\n" }, nil)
	if err != nil {
		t.Fatal(err)
	}
	events := decodeEvents(t, client.Bytes())
	if got := eventKinds(events); got != "checking_cache web_sign_in device_code authenticated" || events[3].Method != "device_code" {
		t.Fatalf("events = %#v", events)
	}
}

func TestWebSignInRejectsUnusableAnswers(t *testing.T) {
	for name, answer := range map[string]func(state string) string{
		"closed window":  func(string) string { return "" },
		"malformed":      func(string) string { return "not json\n" },
		"wrong version":  func(string) string { return `{"v":2,"use_code":true}` + "\n" },
		"oversized":      func(string) string { return strings.Repeat("a", maxWebAnswerBytes+1) + "\n" },
		"other state":    func(string) string { return redirectAnswer(testRedirect + "?code=code&state=other") },
		"missing code":   func(state string) string { return redirectAnswer(testRedirect + "?state=" + state) },
		"denied":         func(state string) string { return redirectAnswer(testRedirect + "?error=access_denied&state=" + state) },
		"similar host":   func(state string) string { return redirectAnswer(testRedirect + ".evil?code=code&state=" + state) },
		"different page": func(state string) string { return redirectAnswer("https://auth/?code=code&state=" + state) },
	} {
		t.Run(name, func(t *testing.T) {
			client, err := runWeb(t, answer, func(context.Context, string, ...oauth2.AuthCodeOption) (*oauth2.Token, error) {
				t.Error("unusable answer was exchanged")
				return nil, errors.New("unexpected exchange")
			})
			if err == nil {
				t.Fatal("Run() succeeded")
			}
			events := decodeEvents(t, client.Bytes())
			if last := events[len(events)-1]; last.Kind != "error" || last.Stage != "web_sign_in" {
				t.Fatalf("terminal event = %#v", last)
			}
		})
	}
}

func TestWebSignInCancelsWhileWaitingForTheClient(t *testing.T) {
	ctx, cancel := context.WithCancel(t.Context())
	reader, writer := io.Pipe()
	defer func() { _ = writer.Close() }()
	_, err := webFlow{answers: reader}.request(ctx, func(string, string) error { cancel(); return nil })
	if !errors.Is(err, errWebSignIn) {
		t.Fatalf("error = %v", err)
	}
}

// A code the player may already have approved is resumed before any window opens.
func TestSavedDeviceCodeIsResumedBeforeWebSignIn(t *testing.T) {
	path := filepath.Join(t.TempDir(), "token.json")
	if err := authcache.SavePendingPrompt(path, &oauth2.DeviceAuthResponse{
		DeviceCode: "device", UserCode: "ABCD-1234", VerificationURI: "https://login.example.test/device",
		Expiry: time.Now().Add(15 * time.Minute), Interval: 5,
	}); err != nil {
		t.Fatal(err)
	}
	var output bytes.Buffer
	err := Run(t.Context(), Config{
		Path: path, Writer: &output, WebAnswers: strings.NewReader(""),
		DeviceToken: func(context.Context, *oauth2.DeviceAuthResponse) (*oauth2.Token, error) {
			return validToken("access", "refresh"), nil
		},
		Refresh: staticRefresh,
	})
	if err != nil {
		t.Fatal(err)
	}
	if got := eventKinds(decodeEvents(t, output.Bytes())); got != "checking_cache device_code authenticated" {
		t.Fatalf("events = %s", got)
	}
}

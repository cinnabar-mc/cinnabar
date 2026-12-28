package authflow

import (
	"bufio"
	"context"
	"encoding/json"
	"errors"
	"io"
	"net/url"
	"time"

	"github.com/hashimthearab/rust-mcbe/core/authcache"
	"github.com/sandertv/gophertunnel/minecraft/auth"
	"golang.org/x/oauth2"
)

const (
	// liveScope is the scope the device flow requests, so both sign-ins save the same kind of token.
	liveScope = "service::user.auth.xboxlive.com::MBI_SSL"
	// maxWebAnswerBytes bounds the client's one answer line.
	maxWebAnswerBytes = 16 << 10
	// webExchangeTimeout bounds redeeming the authorization code.
	webExchangeTimeout = 30 * time.Second
)

var (
	errWebSignIn = errors.New("web sign-in failed")
	// errUseDeviceCode reports that the client asked for the device code instead.
	errUseDeviceCode = errors.New("device code requested")
)

// webAnswer is the JSON line the client writes once: the address its sign-in window was sent to,
// or UseCode when it can show no window or the player prefers the code.
type webAnswer struct {
	Version     int    `json:"v"`
	RedirectURL string `json:"redirect_url"`
	UseCode     bool   `json:"use_code"`
}

// webFlow runs Microsoft's authorization-code sign-in with PKCE. The client shows the page and
// intercepts the redirect, because Microsoft accepts no loopback address for the Android client.
type webFlow struct {
	answers  io.Reader
	exchange func(ctx context.Context, code string, opts ...oauth2.AuthCodeOption) (*oauth2.Token, error)
}

// request publishes the sign-in page, waits for the client's answer and redeems its code. Errors
// carry no provider text, since the redirect holds a credential.
func (f webFlow) request(ctx context.Context, publish func(authorizeURL, redirectURI string) error) (*oauth2.Token, error) {
	verifier, state := oauth2.GenerateVerifier(), oauth2.GenerateVerifier()
	redirectURI := auth.AndroidConfig.RedirectURI
	config := oauth2.Config{
		ClientID: auth.AndroidConfig.ClientID, RedirectURL: redirectURI, Scopes: []string{liveScope},
		Endpoint: oauth2.Endpoint{AuthURL: "https://login.live.com/oauth20_authorize.srf"},
	}
	authorizeURL := config.AuthCodeURL(state, oauth2.S256ChallengeOption(verifier),
		oauth2.SetAuthURLParam("display", "touch"), oauth2.SetAuthURLParam("prompt", "select_account"))
	if err := publish(authorizeURL, redirectURI); err != nil {
		return nil, &webFailure{reason: "web_publish"}
	}
	answer, err := readWebAnswer(ctx, f.answers)
	if err != nil {
		return nil, err
	}
	if answer.UseCode {
		return nil, errUseDeviceCode
	}
	code, err := authorizationCode(answer.RedirectURL, redirectURI, state)
	if err != nil {
		return nil, err
	}
	exchange := f.exchange
	if exchange == nil {
		exchange = auth.AndroidConfig.Exchange
	}
	ctx, cancel := context.WithTimeout(ctx, webExchangeTimeout)
	defer cancel()
	token, err := exchange(ctx, code, oauth2.VerifierOption(verifier), oauth2.SetAuthURLParam("redirect_uri", redirectURI))
	if err != nil {
		return nil, &webFailure{reason: "web_exchange:" + authcache.OAuthFailureReason(err)}
	}
	return token, nil
}

// readWebAnswer reads the client's line. On cancellation the blocked read is left behind; it ends
// with the process or when the host closes the stream.
func readWebAnswer(ctx context.Context, reader io.Reader) (webAnswer, error) {
	type result struct {
		line []byte
		err  error
	}
	read := make(chan result, 1)
	go func() {
		line, err := bufio.NewReader(io.LimitReader(reader, maxWebAnswerBytes)).ReadBytes('\n')
		read <- result{line, err}
	}()
	select {
	case <-ctx.Done():
		return webAnswer{}, &webFailure{reason: "web_cancelled"}
	case got := <-read:
		if got.err != nil {
			return webAnswer{}, &webFailure{reason: "web_closed"}
		}
		var answer webAnswer
		if json.Unmarshal(got.line, &answer) != nil || answer.Version != 1 {
			return webAnswer{}, &webFailure{reason: "web_answer"}
		}
		return answer, nil
	}
}

// authorizationCode returns the code from a redirect that reached redirectURI for this attempt.
func authorizationCode(redirect, redirectURI, state string) (string, error) {
	got, err := url.Parse(redirect)
	if err != nil {
		return "", &webFailure{reason: "web_redirect"}
	}
	want, err := url.Parse(redirectURI)
	if err != nil {
		return "", &webFailure{reason: "web_redirect"}
	}
	// Webviews may normalise the empty path to "/".
	if got.Scheme != want.Scheme || got.Host != want.Host || got.User != nil || (got.Path != "" && got.Path != "/") {
		return "", &webFailure{reason: "web_redirect"}
	}
	query := got.Query()
	if query.Get("state") != state {
		return "", &webFailure{reason: "web_state"}
	}
	switch code := query.Get("code"); {
	case query.Get("error") == "access_denied":
		return "", &webFailure{reason: "web_denied"}
	case query.Get("error") != "" || code == "":
		return "", &webFailure{reason: "web_refused"}
	default:
		return code, nil
	}
}

// webFailure is a failed web sign-in reduced to a credential-free reason for the log.
type webFailure struct {
	reason string
}

func (e *webFailure) Error() string { return errWebSignIn.Error() + ": " + e.reason }

func (e *webFailure) Is(target error) bool { return target == errWebSignIn }

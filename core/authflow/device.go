package authflow

import (
	"bytes"
	"context"
	"crypto/tls"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"log/slog"
	"mime"
	"net"
	"net/http"
	"net/url"
	"sync/atomic"
	"time"

	"github.com/df-mc/go-xsapi/v2/xal"
	"github.com/hashimthearab/rust-mcbe/core/authcache"
	"github.com/sandertv/gophertunnel/minecraft/auth"
	"golang.org/x/oauth2"
)

// DeviceFlow runs Microsoft device authentication. Unset operations use the Android client.
type DeviceFlow struct {
	Authorize func(context.Context) (*oauth2.DeviceAuthResponse, error)
	Token     func(context.Context, *oauth2.DeviceAuthResponse) (*oauth2.Token, error)
	// Pending is the token cache whose prompt is saved while it awaits approval, so a process
	// ended meanwhile resumes the same code; empty saves nothing. See authcache.SavePendingPrompt.
	Pending string
	// Logger records retries and prompt storage failures without account details.
	Logger *slog.Logger
}

// Request validates and publishes a device prompt before polling for its token.
// Provider error details are discarded because they may contain credentials.
func (f DeviceFlow) Request(ctx context.Context, publish func(*oauth2.DeviceAuthResponse) error) (*oauth2.Token, error) {
	if f.Authorize == nil {
		f.Authorize = auth.AndroidConfig.DeviceAuth
	}
	if f.Token == nil {
		f.Token = auth.AndroidConfig.DeviceAccessToken
	}
	response, resumed := f.resume()
	if !resumed {
		var err error
		response, err = f.requestPrompt(ctx)
		if err != nil {
			return nil, &deviceFailure{reason: "device_start:" + authcache.OAuthFailureReason(err)}
		}
		if err := validatePrompt(response); err != nil {
			return nil, &deviceFailure{reason: "device_prompt"}
		}
		f.save(response)
	}
	if err := publish(response); err != nil {
		return nil, &deviceFailure{reason: "device_publish"}
	}
	var lostAnswer atomic.Bool
	token, err := f.Token(tolerantPollContext(ctx, &lostAnswer), response)
	if err == nil || ctx.Err() == nil {
		// The code is settled. A cancelled flow that got no token keeps it, whether the
		// client's process ended or the player cancelled: the next sign-in resumes the
		// unexpired code, which completes at once if the player already approved it.
		f.forget()
	}
	if err != nil {
		if deviceCodeExpired(ctx, response, err) {
			return nil, fmt.Errorf("%w: %w", &deviceFailure{reason: "device_expired"}, errDeviceCodeExpired)
		}
		reason := "device_complete:" + authcache.OAuthFailureReason(err)
		if lostAnswer.Load() {
			reason += ":after_lost_answer"
		}
		return nil, &deviceFailure{reason: reason}
	}
	return token, nil
}

// requestPrompt retries a lost request only while no code has reached the player.
func (f DeviceFlow) requestPrompt(ctx context.Context) (*oauth2.DeviceAuthResponse, error) {
	response, err := f.promptAttempt(ctx, 5*time.Second)
	var network net.Error
	var certificate *tls.CertificateVerificationError
	if !errors.As(err, &network) || errors.As(err, &certificate) || ctx.Err() != nil || errors.Is(err, context.Canceled) {
		return response, err
	}
	select {
	case <-ctx.Done():
		return nil, ctx.Err()
	case <-time.After(250 * time.Millisecond):
		if f.Logger != nil {
			f.Logger.Info("sign-in retrying device code request", "reason", authcache.OAuthFailureReason(err))
		}
		// Allow the full service timeout on a slow connection.
		return f.promptAttempt(ctx, 15*time.Second)
	}
}

// promptAttempt bounds authorization alone, leaving the browser and token polls on the caller's clock.
func (f DeviceFlow) promptAttempt(ctx context.Context, timeout time.Duration) (*oauth2.DeviceAuthResponse, error) {
	client := deviceClient(ctx)
	if client.Timeout > 0 {
		timeout = min(timeout, client.Timeout)
	}
	attempt, cancel := context.WithTimeout(ctx, timeout)
	defer cancel()
	if err := attempt.Err(); err != nil {
		return nil, err
	}
	client.Transport = promptTransport{ctx: attempt, base: client.Transport}
	response, err := f.Authorize(context.WithValue(attempt, oauth2.HTTPClient, &client))
	if ctx.Err() != nil {
		return nil, ctx.Err()
	}
	return response, err
}

// promptTransport binds the attempt to the context-free request created by oauth2.DeviceAuth.
type promptTransport struct {
	ctx  context.Context
	base http.RoundTripper
}

func (t promptTransport) RoundTrip(request *http.Request) (*http.Response, error) {
	response, err := t.base.RoundTrip(request.WithContext(t.ctx))
	if err != nil || response.StatusCode < http.StatusOK || response.StatusCode >= http.StatusMultipleChoices {
		return response, err
	}
	// Preserve a broken connection as a transport error before oauth2 flattens it to text.
	body, err := readDeviceBody(response)
	if err != nil {
		return nil, err
	}
	response.Body = io.NopCloser(bytes.NewReader(body))
	response.ContentLength = int64(len(body))
	return response, nil
}

// resume returns the saved prompt still awaiting approval, if Pending names one.
func (f DeviceFlow) resume() (*oauth2.DeviceAuthResponse, bool) {
	if f.Pending == "" {
		return nil, false
	}
	response := authcache.LoadPendingPrompt(f.Pending, time.Now())
	if response == nil {
		return nil, false
	}
	if validatePrompt(response) != nil {
		f.forget()
		return nil, false
	}
	return response, true
}

// save keeps response for a later process; a failure only costs that process the resume.
func (f DeviceFlow) save(response *oauth2.DeviceAuthResponse) {
	if f.Pending == "" {
		return
	}
	if err := authcache.SavePendingPrompt(f.Pending, response); err != nil && f.Logger != nil {
		f.Logger.Warn("sign-in prompt not saved for resuming", "diagnostic", authcache.FailureDiagnostic(err))
	}
}

// forget removes the saved prompt once its code is settled.
func (f DeviceFlow) forget() {
	if f.Pending == "" {
		return
	}
	if err := authcache.ForgetPendingPrompt(f.Pending); err != nil && f.Logger != nil {
		f.Logger.Warn("settled sign-in prompt not removed", "diagnostic", authcache.FailureDiagnostic(err))
	}
}

// deviceFailure is a failed device flow reduced to a credential-free reason for the log.
type deviceFailure struct {
	reason string
}

func (e *deviceFailure) Error() string { return errDeviceAuthorization.Error() + ": " + e.reason }

func (e *deviceFailure) Is(target error) bool { return target == errDeviceAuthorization }

// deviceCodeExpired distinguishes device expiry from unrelated caller timeouts without retaining provider details.
func deviceCodeExpired(ctx context.Context, response *oauth2.DeviceAuthResponse, err error) bool {
	var providerError *oauth2.RetrieveError
	if errors.As(err, &providerError) && providerError.ErrorCode == "expired_token" {
		return true
	}
	if !errors.Is(err, context.DeadlineExceeded) || response.Expiry.IsZero() || time.Now().Before(response.Expiry) {
		return false
	}
	deadline, hasDeadline := ctx.Deadline()
	return !hasDeadline || !deadline.Before(response.Expiry)
}

// readDeviceBody reads at most the bytes oauth2 consumes.
func readDeviceBody(response *http.Response) ([]byte, error) {
	defer response.Body.Close()
	return io.ReadAll(io.LimitReader(response.Body, 1<<20))
}

// deviceClient copies the configured client so each step can wrap its transport independently.
func deviceClient(ctx context.Context) http.Client {
	client, _ := ctx.Value(oauth2.HTTPClient).(*http.Client)
	if client == nil {
		client, _ = ctx.Value(xal.HTTPClient).(*http.Client)
	}
	if client == nil {
		client = http.DefaultClient
	}
	clone := *client
	if clone.Transport == nil {
		clone.Transport = http.DefaultTransport
	}
	return clone
}

// Device-flow answers that tell oauth2 to keep polling, and to poll more slowly.
var (
	pendingPollResponse  = []byte(`{"error":"authorization_pending"}`)
	slowDownPollResponse = []byte(`{"error":"slow_down"}`)
)

// tolerantPollContext returns ctx with an OAuth HTTP client whose token polls survive every answer
// that leaves the device code unsettled. Mobile systems suspend the app while the player signs in
// through the browser, breaking or timing out in-flight polls, and networks answer with proxy and
// captive-portal pages. Reporting those as pending keeps oauth2's own polling loop, so slow_down
// backoff, rejection, cancellation and device-code expiry still end the flow. lostAnswer is set
// when a poll's answer never arrived, because Microsoft may have redeemed the code in that poll.
func tolerantPollContext(ctx context.Context, lostAnswer *atomic.Bool) context.Context {
	tolerant := deviceClient(ctx)
	tolerant.Transport = pollTransport{base: tolerant.Transport, lostAnswer: lostAnswer}
	return context.WithValue(ctx, oauth2.HTTPClient, &tolerant)
}

// pollTransport passes on redirects and the answers that settle a device code: a token, or an
// OAuth error that is not temporary. A rate limit becomes slow_down and anything else pending.
type pollTransport struct {
	base       http.RoundTripper
	lostAnswer *atomic.Bool
}

func (t pollTransport) RoundTrip(request *http.Request) (*http.Response, error) {
	response, err := t.base.RoundTrip(request)
	if err != nil {
		t.lostAnswer.Store(true)
		return syntheticPoll(request, pendingPollResponse), nil
	}
	body, err := readDeviceBody(response)
	if err != nil {
		t.lostAnswer.Store(true)
		return syntheticPoll(request, pendingPollResponse), nil
	}
	if response.StatusCode == http.StatusTooManyRequests {
		return syntheticPoll(request, slowDownPollResponse), nil
	}
	if !redirects(response) && !settlesDeviceCode(response, body) {
		return syntheticPoll(request, pendingPollResponse), nil
	}
	response.Body = io.NopCloser(bytes.NewReader(body))
	response.ContentLength = int64(len(body))
	return response, nil
}

// redirects reports whether http.Client follows response to another request, which this transport
// then classifies in turn.
func redirects(response *http.Response) bool {
	switch response.StatusCode {
	case http.StatusMovedPermanently, http.StatusFound, http.StatusSeeOther,
		http.StatusTemporaryRedirect, http.StatusPermanentRedirect:
		return response.Header.Get("Location") != ""
	default:
		return false
	}
}

// settlesDeviceCode reports whether the provider itself answered the poll. Pages from proxies and
// captive portals carry neither a token nor an OAuth error, whatever their status.
func settlesDeviceCode(response *http.Response, body []byte) bool {
	if response.StatusCode >= http.StatusInternalServerError {
		return false
	}
	accessToken, code := tokenAnswer(response.Header.Get("Content-Type"), body)
	switch code {
	case "":
		return accessToken != "" && response.StatusCode >= http.StatusOK && response.StatusCode < http.StatusMultipleChoices
	case "server_error", "temporarily_unavailable":
		return false
	default:
		return true
	}
}

// tokenAnswer reads a token response's access token and OAuth error code from the same media
// types oauth2 reads; a body that does not decode has neither.
func tokenAnswer(contentType string, body []byte) (accessToken, code string) {
	media, _, _ := mime.ParseMediaType(contentType)
	if media == "application/x-www-form-urlencoded" || media == "text/plain" {
		values, err := url.ParseQuery(string(body))
		if err != nil {
			return "", ""
		}
		return values.Get("access_token"), values.Get("error")
	}
	var answer struct {
		AccessToken string `json:"access_token"`
		Error       string `json:"error"`
	}
	if json.Unmarshal(body, &answer) != nil {
		return "", ""
	}
	return answer.AccessToken, answer.Error
}

// syntheticPoll builds a device-flow error response for request with the given JSON body.
func syntheticPoll(request *http.Request, body []byte) *http.Response {
	return &http.Response{
		Status: "400 Bad Request", StatusCode: http.StatusBadRequest,
		Proto: "HTTP/1.1", ProtoMajor: 1, ProtoMinor: 1,
		Header:        http.Header{"Content-Type": {"application/json"}},
		Body:          io.NopCloser(bytes.NewReader(body)),
		ContentLength: int64(len(body)),
		Request:       request,
	}
}

// Package authflow exposes Microsoft web and device authentication as a bounded JSONL
// event stream. OAuth tokens remain owned by the Go core and are never encoded
// into an event or error returned to the launcher.
package authflow

import (
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"log/slog"
	"net/url"
	"time"

	"github.com/hashimthearab/rust-mcbe/core/authcache"
	"github.com/sandertv/gophertunnel/minecraft/auth"
	"golang.org/x/oauth2"
)

const maxEventBytes = 4096

var (
	errDeviceAuthorization = errors.New("device authorization failed")
	errDeviceCodeExpired   = errors.New("device code expired")
)

// Config supplies the cache and injectable authentication operations.
type Config struct {
	Path        string
	Writer      io.Writer
	Logger      *slog.Logger
	DeviceAuth  func(context.Context) (*oauth2.DeviceAuthResponse, error)
	DeviceToken func(context.Context, *oauth2.DeviceAuthResponse) (*oauth2.Token, error)
	// WebAnswers carries the client's answer to a web_sign_in event; nil signs in by device code only.
	WebAnswers io.Reader
	// WebExchange redeems a web sign-in's code; nil uses the Android client.
	WebExchange  func(context.Context, string, ...oauth2.AuthCodeOption) (*oauth2.Token, error)
	Refresh      func(*oauth2.Token, io.Writer) oauth2.TokenSource
	CachedSource func(context.Context, authcache.Config) (oauth2.TokenSource, error)
	// CompleteSignIn caches what a join needs beyond the OAuth token; nil skips it.
	CompleteSignIn func(ctx context.Context, path string, source oauth2.TokenSource) error
}

// completeSignInTimeout bounds the service exchange; a failure leaves it to the first join.
const completeSignInTimeout = 30 * time.Second

type event struct {
	Version         int    `json:"v"`
	Kind            string `json:"event"`
	VerificationURI string `json:"verification_uri,omitempty"`
	AuthorizeURL    string `json:"authorize_url,omitempty"`
	RedirectURI     string `json:"redirect_uri,omitempty"`
	SignupURL       string `json:"signup_url,omitempty"`
	UserCode        string `json:"user_code,omitempty"`
	Method          string `json:"method,omitempty"`
	Stage           string `json:"stage,omitempty"`
	Message         string `json:"message,omitempty"`
	Result          string `json:"result,omitempty"`
	Reason          string `json:"reason,omitempty"`
	Account         string `json:"account,omitempty"`
}

// Run validates or acquires a token, persists it through authcache, emits a
// terminal authenticated event, and then discards the token source.
func Run(ctx context.Context, config Config) error {
	writer := config.Writer
	if writer == nil {
		writer = io.Discard
	}
	if config.Path == "" {
		return fail(writer, "configuration", "Authentication cache is not configured.")
	}
	if err := emit(writer, event{Version: 1, Kind: "checking_cache"}); err != nil {
		return err
	}
	refresh := config.Refresh
	if refresh == nil {
		refresh = auth.AndroidConfig.RefreshTokenSourceWriter
	}
	method := "cached"
	request := func(ctx context.Context, _ io.Writer) (*oauth2.Token, error) {
		flow := DeviceFlow{Authorize: config.DeviceAuth, Token: config.DeviceToken, Pending: config.Path, Logger: config.Logger}
		// A saved code may already be approved, so it is resumed before a window is offered.
		if _, resumable := flow.resume(); config.WebAnswers != nil && !resumable {
			token, err := config.requestWeb(ctx, writer)
			if err == nil {
				method = "web"
			}
			if !errors.Is(err, errUseDeviceCode) {
				return token, err
			}
		}
		config.logStep("sign-in requesting device code")
		token, err := flow.Request(ctx, func(response *oauth2.DeviceAuthResponse) error {
			if err := emit(writer, event{
				Version: 1, Kind: "device_code", VerificationURI: response.VerificationURI,
				UserCode: response.UserCode,
			}); err != nil {
				return err
			}
			config.logStep("sign-in waiting for browser approval")
			return nil
		})
		if err != nil {
			return nil, err
		}
		config.logStep("sign-in approved in browser")
		method = "device_code"
		return token, nil
	}
	// This step waits for the saved account's lock, which a leftover core process can hold.
	config.logStep("sign-in checking saved account")
	source := config.CachedSource
	if source == nil {
		source = authcache.Source
	}
	var refreshErr error
	signedIn, err := source(ctx, authcache.Config{
		Path: config.Path, Writer: io.Discard, Request: request, Logger: config.Logger,
		Refresh: func(token *oauth2.Token, writer io.Writer) oauth2.TokenSource {
			saved := refresh(token, writer)
			if saved == nil {
				return nil
			}
			return recordingSource{source: saved, failure: &refreshErr}
		},
	})
	if err != nil {
		stage := "cache"
		message := "Could not validate the saved account."
		if errors.Is(err, errDeviceAuthorization) {
			stage = "device_code"
			message = "Microsoft sign-in did not complete. Try again."
		}
		if errors.Is(err, errDeviceCodeExpired) {
			stage = "device_code"
			message = "Your sign-in code expired. Try again."
		}
		if errors.Is(err, errWebSignIn) {
			stage = "web_sign_in"
			message = "Microsoft sign-in did not complete. Try again."
		}
		if errors.Is(ctx.Err(), context.Canceled) {
			stage, message = "cancelled", "Sign-in was cancelled."
		}
		if config.Logger != nil {
			config.Logger.Error("authentication failed", "stage", stage, "diagnostic", failureDiagnostic(err))
		}
		return fail(writer, stage, message)
	}
	config.logStep("sign-in token ready")
	// Microsoft was just unreachable for the saved sign-in, so the first join completes it instead.
	if config.CompleteSignIn != nil && (method != "cached" || refreshErr == nil) {
		config.logStep("sign-in completing Xbox sign-in")
		if err := completeXboxSignIn(ctx, config, signedIn, writer); err != nil {
			return err
		}
	}
	return emit(writer, event{Version: 1, Kind: "authenticated", Method: method})
}

// requestWeb offers the sign-in page to the client and redeems its answer.
func (c Config) requestWeb(ctx context.Context, writer io.Writer) (*oauth2.Token, error) {
	c.logStep("sign-in waiting for the sign-in window")
	token, err := webFlow{answers: c.WebAnswers, exchange: c.WebExchange}.request(ctx, func(authorizeURL, redirectURI string) error {
		return emit(writer, event{Version: 1, Kind: "web_sign_in", AuthorizeURL: authorizeURL, RedirectURI: redirectURI})
	})
	if err == nil {
		c.logStep("sign-in approved in the sign-in window")
	}
	return token, err
}

// logStep records how far sign-in has got, so a log from a stuck attempt shows what it waits on.
func (c Config) logStep(step string) {
	if c.Logger != nil {
		c.Logger.Info(step)
	}
}

// failureDiagnostic reports the credential-free reason sign-in failed.
func failureDiagnostic(err error) string {
	var device *deviceFailure
	if errors.As(err, &device) {
		return device.reason
	}
	var web *webFailure
	if errors.As(err, &web) {
		return web.reason
	}
	return authcache.FailureDiagnostic(err)
}

func validatePrompt(response *oauth2.DeviceAuthResponse) error {
	if response == nil || len(response.UserCode) == 0 || len(response.UserCode) > 64 {
		return errors.New("device authorization returned an invalid code")
	}
	for _, character := range response.UserCode {
		if character < 0x21 || character > 0x7e {
			return errors.New("device authorization returned an invalid code")
		}
	}
	parsed, err := url.Parse(response.VerificationURI)
	if err != nil || parsed.Scheme != "https" || parsed.Host == "" || parsed.User != nil {
		return errors.New("device authorization returned an invalid URL")
	}
	return nil
}

func fail(writer io.Writer, stage, message string) error {
	if err := emit(writer, event{Version: 1, Kind: "error", Stage: stage, Message: message}); err != nil {
		return err
	}
	return fmt.Errorf("authentication %s: %s", stage, message)
}

func emit(writer io.Writer, value event) error {
	line, err := json.Marshal(value)
	if err != nil {
		return errors.New("encode authentication event")
	}
	if len(line)+1 > maxEventBytes {
		return errors.New("authentication event exceeds size limit")
	}
	line = append(line, '\n')
	for len(line) != 0 {
		written, err := writer.Write(line)
		if err != nil || written <= 0 || written > len(line) {
			return errors.New("write authentication event")
		}
		line = line[written:]
	}
	return nil
}

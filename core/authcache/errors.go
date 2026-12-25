package authcache

import (
	"context"
	"crypto/tls"
	"errors"
	"fmt"
	"net/http"
	"net/url"
	"syscall"

	"github.com/df-mc/go-xsapi/v2/xal/sisu"
	"golang.org/x/oauth2"
)

// errInvalidCache marks unusable token contents read from a trusted cache file.
var errInvalidCache = errors.New("invalid auth cache contents")

// errSignInRejected reports that Microsoft refused the saved sign-in, so only a new one can help.
var errSignInRejected = errors.New("authentication: Microsoft rejected the saved sign-in")

// cacheFailure retains an owned operation alongside the original error for safe diagnostics.
type cacheFailure struct {
	operation string
	err       error
}

func (e *cacheFailure) Error() string { return e.err.Error() }
func (e *cacheFailure) Unwrap() error { return e.err }

// FailureDiagnostic reports an owned operation and numeric OS error, if present.
// Unknown errors are never formatted because provider errors may contain credentials.
func FailureDiagnostic(err error) string {
	var failure *cacheFailure
	if !errors.As(err, &failure) {
		return "unclassified"
	}
	diagnostic := "cache_" + failure.operation
	var code syscall.Errno
	if errors.As(err, &code) {
		return fmt.Sprintf("%s:os_%d", diagnostic, code)
	}
	return diagnostic
}

// credentialError preserves actionable Xbox signup errors while replacing other provider errors
// with a message that cannot expose credentials or response contents.
func credentialError(err error, operation string) error {
	var signup *sisu.AccountCreationRequiredError
	if errors.As(err, &signup) {
		return signup
	}
	return errors.New("authentication: " + operation)
}

// CredentialsRejected reports whether Microsoft refused the stored refresh token, rather than
// being unreachable. A rate limit or server error never settles it, whatever its body says.
func CredentialsRejected(err error) bool {
	var provider *oauth2.RetrieveError
	if !errors.As(err, &provider) {
		return false
	}
	if provider.Response != nil && (provider.Response.StatusCode == http.StatusTooManyRequests ||
		provider.Response.StatusCode >= http.StatusInternalServerError) {
		return false
	}
	switch provider.ErrorCode {
	case "invalid_grant", "interaction_required", "consent_required", "login_required":
		return true
	}
	return false
}

// standardErrorCodes are the OAuth token errors of RFC 6749 section 5.2, RFC 8628 section 3.5,
// OpenID Connect and Microsoft's device-code flow that may be logged; any other
// provider-controlled value is reduced to a marker.
var standardErrorCodes = map[string]struct{}{
	"access_denied": {}, "account_selection_required": {}, "authorization_declined": {},
	"authorization_pending": {}, "bad_verification_code": {},
	"consent_required": {}, "expired_token": {}, "interaction_required": {}, "invalid_client": {},
	"invalid_grant": {}, "invalid_request": {}, "invalid_scope": {}, "login_required": {},
	"server_error": {}, "slow_down": {}, "temporarily_unavailable": {}, "unauthorized_client": {},
	"unsupported_grant_type": {},
}

// OAuthFailureReason classifies a failed OAuth request without keeping any provider text: only the HTTP
// status, a standard OAuth error code and the kind of connection failure survive.
func OAuthFailureReason(err error) string {
	var provider *oauth2.RetrieveError
	var certificate *tls.CertificateVerificationError
	var timeout interface{ Timeout() bool }
	var request *url.Error
	switch {
	case errors.As(err, &provider):
		return providerReason(provider)
	case errors.Is(err, context.Canceled):
		return "cancelled"
	case errors.As(err, &certificate):
		return "tls"
	case errors.Is(err, context.DeadlineExceeded), errors.As(err, &timeout) && timeout.Timeout():
		return "timeout"
	case errors.As(err, &request):
		return "transport"
	default:
		return "invalid_response"
	}
}

// providerReason names a provider's answer by its status and, when standard, its OAuth error code.
func providerReason(provider *oauth2.RetrieveError) string {
	reason := "http_unknown"
	if provider.Response != nil {
		reason = fmt.Sprintf("http_%d", provider.Response.StatusCode)
	}
	if provider.ErrorCode == "" {
		return reason
	}
	if _, standard := standardErrorCodes[provider.ErrorCode]; standard {
		return reason + ":" + provider.ErrorCode
	}
	return reason + ":unrecognized_code"
}

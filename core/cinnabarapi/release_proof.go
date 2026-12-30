package cinnabarapi

import (
	"crypto/hmac"
	"crypto/sha256"
	"encoding/base64"
)

// releaseKey is this build's own key, stamped by release CI (packaging/common/core-ldflags.sh).
// Builds from source have none. It can be extracted from a package, so it hints at the build and secures nothing.
var releaseKey string

// releaseProofPrefix precedes the server's nonce in the release proof.
const releaseProofPrefix = "cinnabar-api/v1/release:"

// releaseProof returns the unpadded base64url HMAC-SHA256 over the nonce under key, or nothing without a key.
func releaseProof(key, nonce string) string {
	if key == "" {
		return ""
	}
	mac := hmac.New(sha256.New, []byte(key))
	mac.Write([]byte(releaseProofPrefix + nonce))
	return base64.RawURLEncoding.EncodeToString(mac.Sum(nil))
}

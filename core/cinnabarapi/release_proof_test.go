package cinnabarapi

import (
	"os"
	"os/exec"
	"path/filepath"
	"reflect"
	"strings"
	"testing"
)

// The API's tests and packaging/tests/test_release_key.py pin the same build key and proof.
const (
	testReleaseKey   = "XBzk7DwbD8KYIH1m2bQcOyXiCP_wwiU6M-v_v_XaWMg"
	testReleaseProof = "heWZAMcPgxu3Pyx-DK4TUzSQihV71yfxrsSQkvczUSs"
)

func TestReleaseProofMatchesTheAPI(t *testing.T) {
	nonce := strings.Repeat("A", 43)
	if got := releaseProof(testReleaseKey, nonce); got != testReleaseProof {
		t.Fatalf("proof = %q", got)
	}
	if got := releaseProof("", nonce); got != "" {
		t.Fatalf("a build from source sent %q", got)
	}
}

// The handshake proves the server's own nonce, and a build from source leaves the field out.
func TestHandshakeCarriesTheReleaseProof(t *testing.T) {
	t.Cleanup(func() { releaseKey = "" })
	for _, key := range []string{"", testReleaseKey} {
		releaseKey = key
		api := newFakeAPI(t)
		client := newTestClient(t, api, nil)
		client.Configure(testConfig)
		session := receive(t, api.sessions)
		if want := releaseProof(key, session.nonce); session.proof.ReleaseProof != want {
			t.Fatalf("proof = %q, want %q", session.proof.ReleaseProof, want)
		}
		client.Close()
	}
}

// The linker ignores a -X flag whose variable does not exist, so a rename would silently ship unproven packages.
func TestReleaseKeyStampNamesThisVariable(t *testing.T) {
	bash, err := exec.LookPath("bash")
	if err != nil {
		t.Skip("bash is not installed")
	}
	file := filepath.Join(t.TempDir(), "release-key")
	if err := os.WriteFile(file, []byte(testReleaseKey), 0o600); err != nil {
		t.Fatal(err)
	}
	command := exec.Command(bash, "../../packaging/common/core-ldflags.sh")
	command.Env = append(os.Environ(), "CINNABAR_RELEASE_KEY_FILE="+filepath.ToSlash(file))
	output, err := command.Output()
	if err != nil {
		t.Fatal(err)
	}
	want := "-X " + reflect.TypeFor[Client]().PkgPath() + ".releaseKey=" + testReleaseKey
	if !strings.Contains(string(output), want) {
		t.Fatalf("stamp %q lacks %q", output, want)
	}
}

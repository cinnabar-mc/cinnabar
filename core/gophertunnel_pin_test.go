package core_test

import (
	"os"
	"os/exec"
	"path/filepath"
	"regexp"
	"strings"
	"testing"
)

// Each module that replaces a library the client core replaces must use the same commit, or its
// transport differs from the core's.
func TestModulesPinTheCoreTransportForks(t *testing.T) {
	core := replacements(t, "go.mod")
	for _, upstream := range []string{"github.com/sandertv/gophertunnel", "github.com/sandertv/go-raknet", "github.com/df-mc/go-nethernet"} {
		if core[upstream] == "" {
			t.Errorf("core/go.mod does not replace %s with the fork", upstream)
		}
	}
	var modules []string
	for _, pattern := range []string{"../tools/*/go.mod", "../examples/*/go.mod"} {
		found, err := filepath.Glob(pattern)
		if err != nil {
			t.Fatal(err)
		}
		modules = append(modules, found...)
	}
	for _, module := range modules {
		data, err := os.ReadFile(module)
		if err != nil {
			t.Fatal(err)
		}
		// A library that builds its NetherNet listener on another WebRTC major holds its
		// module to the transport of that major until the library moves.
		if major := regexp.MustCompile(`(?m)^\s*(github\.com/pion/webrtc/v\d+)\s+v`).FindSubmatch(data); major != nil && core[string(major[1])] == "" {
			t.Logf("%s builds %s, not the core's WebRTC; its pins are not compared", module, major[1])
			continue
		}
		pins := replacements(t, module)
		// A module on the go-nethernet fork also needs each replacement the fork relies on.
		forked := pins["github.com/df-mc/go-nethernet"] != ""
		for upstream, pin := range core {
			required := forked && regexp.MustCompile(`(?m)^\s*(require\s+)?`+regexp.QuoteMeta(upstream)+`\s+v`).Match(data)
			if got := pins[upstream]; got != pin && (required || got != "") {
				t.Errorf("%s replaces %s with %q, core with %q", module, upstream, got, pin)
			}
		}
	}
}

// Go applies only the main module's replacements, so the core must repeat those of the
// go-nethernet fork it builds, or it compiles upstream pion without the fork's transport fixes.
func TestCoreRepeatsGoNetherNetReplacements(t *testing.T) {
	manifest, err := exec.Command("go", "list", "-m", "-f", "{{.GoMod}}", "github.com/df-mc/go-nethernet").Output()
	if err != nil {
		t.Fatalf("locate go-nethernet's go.mod: %v", err)
	}
	fork := replacements(t, strings.TrimSpace(string(manifest)))
	if len(fork) == 0 {
		t.Fatal("go-nethernet's go.mod has no replacements; this check no longer guards anything")
	}
	core := replacements(t, "go.mod")
	for upstream, pin := range fork {
		if core[upstream] != pin {
			t.Errorf("core/go.mod replaces %s with %q, go-nethernet with %q", upstream, core[upstream], pin)
		}
	}
}

// replacements reads a module manifest's replace directives as upstream path to "module version".
func replacements(t *testing.T, manifest string) map[string]string {
	t.Helper()
	data, err := os.ReadFile(manifest)
	if err != nil {
		t.Fatal(err)
	}
	pins := map[string]string{}
	for _, match := range regexp.MustCompile(`(?m)^\s*(?:replace\s+)?(\S+)[ \t]+=>[ \t]+(\S+[ \t]+\S+)`).FindAllSubmatch(data, -1) {
		pins[string(match[1])] = strings.Join(strings.Fields(string(match[2])), " ")
	}
	return pins
}

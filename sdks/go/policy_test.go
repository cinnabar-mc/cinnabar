package policy

import (
	"bytes"
	"encoding/json"
	"errors"
	"fmt"
	"math"
	"os"
	"strings"
	"sync"
	"testing"
)

func TestEncodeMatchesGoldenFixture(t *testing.T) {
	fixture, err := os.ReadFile("testdata/policy.json")
	if err != nil {
		t.Fatal(err)
	}
	var want bytes.Buffer
	if err := json.Compact(&want, fixture); err != nil {
		t.Fatal(err)
	}
	got, err := Encode(12, Policy{
		DisabledFeatures: []string{"cinnabar:freelook", "cinnabar:snaplook"},
		DisabledModules:  map[string][]string{"cinnabar-client-mod": {"zoom"}},
		DisabledMods:     []string{"example:replay"},
		Reason:           "Ranked match",
	})
	if err != nil {
		t.Fatal(err)
	}
	if !bytes.Equal(got, want.Bytes()) {
		t.Fatalf("got  %s\nwant %s", got, want.Bytes())
	}
}

func TestEncodeOmitsEmptyFields(t *testing.T) {
	for name, p := range map[string]Policy{
		"zero":  {},
		"empty": {DisabledFeatures: []string{}, DisabledModules: map[string][]string{}, DisabledMods: []string{}},
		"modules without IDs": {
			DisabledModules: map[string][]string{"nil": nil, "empty": {}},
		},
	} {
		got, err := Encode(math.MaxUint64, p)
		if err != nil {
			t.Fatalf("%s: %v", name, err)
		}
		if want := `{"revision":18446744073709551615}`; string(got) != want {
			t.Errorf("%s: got %s, want %s", name, got, want)
		}
	}
}

func TestEncodeLeavesCallerPolicyUnchanged(t *testing.T) {
	p := Policy{DisabledModules: map[string][]string{"mod": {"zoom"}, "empty": nil}}
	got, err := Encode(1, p)
	if err != nil {
		t.Fatal(err)
	}
	if want := `{"revision":1,"disabled_modules":{"mod":["zoom"]}}`; string(got) != want {
		t.Errorf("got %s, want %s", got, want)
	}
	if len(p.DisabledModules) != 2 {
		t.Errorf("caller's modules changed: %v", p.DisabledModules)
	}
}

func TestEncodeChecksIDsInEveryField(t *testing.T) {
	fields := map[string]func(id string) Policy{
		"feature":      func(id string) Policy { return Policy{DisabledFeatures: []string{"ok", id}} },
		"module owner": func(id string) Policy { return Policy{DisabledModules: map[string][]string{id: {"ok"}}} },
		"module":       func(id string) Policy { return Policy{DisabledModules: map[string][]string{"ok": {id}}} },
		"mod":          func(id string) Policy { return Policy{DisabledMods: []string{"ok", id}} },
	}
	valid := []string{"a", "AZaz09_.:-", strings.Repeat("x", MaxIDBytes)}
	invalid := []string{"", strings.Repeat("x", MaxIDBytes+1), "a b", "a/b", "a\n", "é", "\xff"}
	for field, policy := range fields {
		for _, id := range valid {
			if _, err := Encode(1, policy(id)); err != nil {
				t.Errorf("%s %q: %v", field, id, err)
			}
		}
		for _, id := range invalid {
			if payload, err := Encode(1, policy(id)); err == nil {
				t.Errorf("%s %q: encoded %s", field, id, payload)
			}
		}
	}
}

func TestEncodeChecksReason(t *testing.T) {
	for _, reason := range []string{
		strings.Repeat("x", MaxReasonBytes),
		strings.Repeat("é", MaxReasonBytes/2),
		`"<quoted>" & more`,
	} {
		payload, err := Encode(1, Policy{Reason: reason})
		if err != nil {
			t.Errorf("%q: %v", reason, err)
			continue
		}
		var decoded struct{ Reason string }
		if err := json.Unmarshal(payload, &decoded); err != nil || decoded.Reason != reason {
			t.Errorf("%q decoded as %q, %v", reason, decoded.Reason, err)
		}
	}
	for _, reason := range []string{strings.Repeat("é", MaxReasonBytes/2) + "x", "\xff"} {
		if payload, err := Encode(1, Policy{Reason: reason}); err == nil {
			t.Errorf("%q: encoded %s", reason, payload)
		}
	}
}

func TestEncodeRejectsRevisionZero(t *testing.T) {
	if payload, err := Encode(0, Policy{}); err == nil {
		t.Fatalf("encoded %s", payload)
	}
}

func TestEncodeBoundsPayload(t *testing.T) {
	// 124 full IDs leave room for one more that is shorter than MaxIDBytes.
	policy := func(last int) Policy {
		mods := make([]string, 0, 125)
		for len(mods) < 124 {
			mods = append(mods, strings.Repeat("x", MaxIDBytes))
		}
		return Policy{DisabledMods: append(mods, strings.Repeat("x", last))}
	}
	short, err := Encode(1, policy(1))
	if err != nil {
		t.Fatal(err)
	}
	fits := 1 + MaxPayloadBytes - len(short)
	full, err := Encode(1, policy(fits))
	if err != nil || len(full) != MaxPayloadBytes {
		t.Fatalf("payload of %d bytes: %v, want %d", len(full), err, MaxPayloadBytes)
	}
	if payload, err := Encode(1, policy(fits+1)); err == nil {
		t.Fatalf("encoded %d bytes", len(payload))
	}
}

type message struct {
	channel string
	payload string
}

func TestSenderNumbersSnapshots(t *testing.T) {
	var sent []message
	s := NewSender(func(channel string, payload []byte) error {
		sent = append(sent, message{channel, string(payload)})
		return nil
	})
	if err := s.Send(Policy{DisabledMods: []string{"example:replay"}}); err != nil {
		t.Fatal(err)
	}
	if err := s.Send(Policy{DisabledMods: []string{"not valid"}}); err == nil {
		t.Fatal("invalid policy was accepted")
	}
	if err := s.Clear(); err != nil {
		t.Fatal(err)
	}
	want := []message{
		{Channel, `{"revision":1,"disabled_mods":["example:replay"]}`},
		{Channel, `{"revision":2}`},
	}
	if fmt.Sprint(sent) != fmt.Sprint(want) {
		t.Fatalf("got %v, want %v", sent, want)
	}
}

func TestSenderDoesNotReuseRevisionAfterFailedWrite(t *testing.T) {
	failure := errors.New("connection lost")
	var sent []string
	s := NewSender(func(_ string, payload []byte) error {
		sent = append(sent, string(payload))
		if len(sent) == 1 {
			return failure
		}
		return nil
	})
	if err := s.Clear(); !errors.Is(err, failure) {
		t.Fatalf("got %v, want the write error", err)
	}
	if err := s.Clear(); err != nil {
		t.Fatal(err)
	}
	if want := `{"revision":2}`; sent[1] != want {
		t.Fatalf("got %s, want %s", sent[1], want)
	}
}

func TestSenderWritesInRevisionOrderWhenShared(t *testing.T) {
	const sends = 50
	var sent []string
	s := NewSender(func(_ string, payload []byte) error {
		sent = append(sent, string(payload))
		return nil
	})
	var wg sync.WaitGroup
	for i := 0; i < sends; i++ {
		wg.Add(1)
		go func() {
			defer wg.Done()
			if err := s.Clear(); err != nil {
				t.Error(err)
			}
		}()
	}
	wg.Wait()
	if len(sent) != sends {
		t.Fatalf("sent %d messages, want %d", len(sent), sends)
	}
	for i, payload := range sent {
		if want := fmt.Sprintf(`{"revision":%d}`, i+1); payload != want {
			t.Fatalf("message %d is %s, want %s", i, payload, want)
		}
	}
}

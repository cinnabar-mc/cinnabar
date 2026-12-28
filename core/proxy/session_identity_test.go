package proxy

import (
	"context"
	"encoding/json"
	"errors"
	"math"
	"slices"
	"testing"
	"time"

	"github.com/hashimthearab/rust-mcbe/core/authcache"
	"github.com/sandertv/gophertunnel/minecraft"
	"github.com/sandertv/gophertunnel/minecraft/device"
	"github.com/sandertv/gophertunnel/minecraft/protocol"
	"github.com/sandertv/gophertunnel/minecraft/protocol/login"
	"github.com/sandertv/gophertunnel/minecraft/protocol/packet"
)

func TestSessionDialerDerivesSelfSignedIDFromCoreDevice(t *testing.T) {
	t.Parallel()
	profile := device.Profile{
		OS: protocol.DeviceAndroid, Model: "Fixture Android",
		ID: "00112233445566778899aabbccddeeff",
	}
	for _, test := range []struct {
		name, incoming string
		absent         bool
	}{
		{name: "absent", absent: true},
		{name: "empty"},
		{name: "first join", incoming: "00000000-0000-4000-8000-000000000001"},
		{name: "next join", incoming: "00000000-0000-4000-8000-000000000002"},
	} {
		t.Run(test.name, func(t *testing.T) {
			request := testSessionConnect(t)
			var input login.ClientData
			if err := json.Unmarshal(request.ClientData, &input); err != nil {
				t.Fatal(err)
			}
			input.ClientRandomID = 0x0102030405060708
			input.SelfSignedID = test.incoming
			input.DeviceID = "ffeeddccbbaa99887766554433221100"
			input.PlatformOfflineID = "00000000-0000-4000-8000-000000000003"
			input.PlatformOnlineID = "123456789"
			input.PlayFabID = "0123456789abcdef"
			input.CapeID = "fixture-cape"
			input.SkinID = "fixture-skin.Custom"
			input.SkinGeometry = "e30="
			input.ExtraData = map[string]json.RawMessage{"FixtureClaim": json.RawMessage(`{"value":7}`)}
			input.MarkClaims("ClientRandomId", "SelfSignedId", "DeviceId", "PlatformOfflineId", "PlatformOnlineId",
				"PlayFabId", "CapeId", "SkinId", "SkinGeometryData")
			encoded, err := json.Marshal(input)
			if err != nil {
				t.Fatal(err)
			}
			if test.absent {
				var fields map[string]json.RawMessage
				if err := json.Unmarshal(encoded, &fields); err != nil {
					t.Fatal(err)
				}
				delete(fields, "SelfSignedId")
				encoded, err = json.Marshal(fields)
				if err != nil {
					t.Fatal(err)
				}
			}
			request.ClientData = encoded
			if err := json.Unmarshal(encoded, &input); err != nil {
				t.Fatal(err)
			}
			want := input
			profile.Apply(&want)
			want.SelfSignedID = ""
			want.MarkClaims("SelfSignedId")
			slices.Sort(want.ClaimOrder)
			wantJSON, err := json.Marshal(want)
			if err != nil {
				t.Fatal(err)
			}
			// Recreating the downstream also recreates its login state.
			for range 2 {
				downstream, err := newSessionDownstream(request, &profile)
				if err != nil {
					t.Fatal(err)
				}
				gotJSON, err := json.Marshal(downstream.ClientData())
				if err != nil {
					t.Fatal(err)
				}
				if string(gotJSON) != string(wantJSON) {
					t.Fatalf("login claims differ: SelfSignedId = %q, want %q",
						downstream.ClientData().SelfSignedID, want.SelfSignedID)
				}
				assertSessionDialerSelfSignedID(t, downstream, "838a88a9-913f-32d3-8ab3-a5dc55cc55a0")
			}
		})
	}
}

func TestSessionDownstreamKeepsCallerIdentityWithoutCoreDevice(t *testing.T) {
	t.Parallel()
	request := testSessionConnect(t)
	var input login.ClientData
	if err := json.Unmarshal(request.ClientData, &input); err != nil {
		t.Fatal(err)
	}
	input.SelfSignedID = "00000000-0000-4000-8000-000000000001"
	input.DeviceID = "caller-device"
	input.MarkClaims("SelfSignedId", "DeviceId")
	request.ClientData, _ = json.Marshal(input)
	downstream, err := newSessionDownstream(request, nil)
	if err != nil {
		t.Fatal(err)
	}
	got, err := json.Marshal(downstream.ClientData())
	if err != nil {
		t.Fatal(err)
	}
	if string(got) != string(request.ClientData) {
		t.Fatal("caller-provided login claims changed")
	}
}

func TestSessionDownstreamRejectsMissingCoreDeviceID(t *testing.T) {
	t.Parallel()
	profile := device.Profile{OS: protocol.DeviceAndroid, Model: "Fixture Android", ID: "00112233445566778899aabbccddeeff"}
	profile.ID = ""
	if _, err := newSessionDownstream(testSessionConnect(t), &profile); !errors.Is(err, errMalformedSession) {
		t.Fatalf("missing core device ID: %v", err)
	}
}

// assertSessionDialerSelfSignedID checks the upstream login produced from a session's actual client data.
func assertSessionDialerSelfSignedID(t *testing.T, downstream *sessionDownstream, want string) {
	t.Helper()
	listener, network := newAdmissionTestListener(t, nil)
	done := make(chan error, 1)
	go func() {
		conn, err := listener.Accept()
		if err == nil {
			upstream := conn.(*minecraft.Conn)
			defer upstream.Close()
			if upstream.ClientData().SelfSignedID != want {
				err = errors.New("upstream SelfSignedId differs from the regression vector")
			} else if upstream.ClientData().SkinID != downstream.ClientData().SkinID {
				err = errors.New("upstream login changed the session skin ID")
			} else if upstream.ClientData().PlatformType != downstream.ClientData().PlatformType {
				err = errors.New("upstream login changed the session platform type")
			} else {
				err = upstream.WritePacketImmediate(&packet.StartGame{EntityRuntimeID: 9})
				if err == nil {
					_, _ = upstream.ReadPacket()
				}
			}
		}
		done <- err
	}()
	ctx, cancel := context.WithTimeout(t.Context(), 5*time.Second)
	defer cancel()
	dialer := newUpstreamDialerForAdmission(downstream, nil, nil, nil, false)
	conn, err := dialer.DialContextNetwork(ctx, network, "")
	if err != nil {
		_ = listener.Close()
		t.Fatalf("dial: %v; server: %v", err, <-done)
	}
	got := conn.ClientData()
	_ = conn.Close()
	if err := <-done; err != nil {
		t.Fatal(err)
	}
	wantData := downstream.ClientData()
	identityChanged := got.ClientRandomID != wantData.ClientRandomID || got.DeviceID != wantData.DeviceID
	if got.SelfSignedID != want || identityChanged || got.PlatformType != wantData.PlatformType || got.SkinID != wantData.SkinID {
		t.Fatal("upstream login changed the session identity inputs or derived a different SelfSignedId")
	}
}

func TestSessionDialerSelfSignedIDVectors(t *testing.T) {
	for _, test := range []struct {
		name string
		id   int64
		want string
	}{
		{name: "minimum", id: math.MinInt64, want: "5edb9ba0-4706-3dd7-a52b-24e7790f4d98"},
		{name: "maximum", id: math.MaxInt64, want: "8c2bc487-6daa-3b9b-8116-dfda6d1a32ce"},
		{name: "negative", id: -1, want: "3e6f158c-edd9-3059-b123-396df53ce814"},
		{name: "zero", id: 0, want: "6e6069e0-2a0c-3fca-97bd-72c46440d781"},
	} {
		t.Run(test.name, func(t *testing.T) {
			request := testSessionConnect(t)
			var input login.ClientData
			if err := json.Unmarshal(request.ClientData, &input); err != nil {
				t.Fatal(err)
			}
			input.ClientRandomID = test.id
			input.MarkClaims("ClientRandomId")
			var err error
			request.ClientData, err = json.Marshal(input)
			if err != nil {
				t.Fatal(err)
			}
			profile := device.Profile{OS: protocol.DeviceAndroid, Model: "Fixture Android", ID: "00112233445566778899aabbccddeeff"}
			profile.ID = "audit-device-id"
			downstream, err := newSessionDownstream(request, &profile)
			if err != nil {
				t.Fatal(err)
			}
			assertSessionDialerSelfSignedID(t, downstream, test.want)
		})
	}
}

// TestSessionLoginClaimsAreSortedAndHashTheWindowsDevice pins the claim order and Win32 device ID a
// server receives, with and without a host's nonce.
func TestSessionLoginClaimsAreSortedAndHashTheWindowsDevice(t *testing.T) {
	t.Parallel()
	// The saved ID has a random UUID's version and variant digits.
	profile := device.Profile{OS: protocol.DeviceWin32, Model: "Fixture", ID: "0f0f0f0f0f0f4f0f8f0f0f0f0f0f0f0f"}
	request := testSessionConnect(t)
	var fields map[string]json.RawMessage
	if err := json.Unmarshal(request.ClientData, &fields); err != nil {
		t.Fatal(err)
	}
	// The Rust client sends sorted claims, an empty PlayFabId and no device claims.
	fields["PlayFabId"], fields["ProfileHash"] = json.RawMessage(`""`), json.RawMessage(`""`)
	for _, name := range []string{"SkinId", "UIProfile", "ThirdPartyName"} {
		if _, ok := fields[name]; !ok {
			fields[name] = json.RawMessage(`""`)
		}
	}
	fields["UIProfile"] = json.RawMessage(`0`)
	for _, name := range []string{"DefaultInputMode", "DeviceId", "DeviceModel", "DeviceOS", "SelfSignedId"} {
		delete(fields, name)
	}
	request.ClientData, _ = json.Marshal(fields)
	for _, nonce := range []string{"", "host-nonce"} {
		downstream, err := newSessionDownstream(request, &profile)
		if err != nil {
			t.Fatal(err)
		}
		data := downstream.ClientData()
		data.Nonce = nonce
		encoded, err := json.Marshal(data)
		if err != nil {
			t.Fatal(err)
		}
		var sent login.ClientData
		if err := json.Unmarshal(encoded, &sent); err != nil {
			t.Fatal(err)
		}
		if !slices.IsSorted(sent.ClaimOrder) {
			t.Errorf("nonce %q: login claims are not sorted: %v", nonce, sent.ClaimOrder)
		}
		if slices.Contains(sent.ClaimOrder, "Nonce") != (nonce != "") || sent.Nonce != nonce {
			t.Errorf("nonce %q: sent %q", nonce, sent.Nonce)
		}
		if want := login.DeviceID("3703a2559ac9fc438feb1f8f169be00b"); sent.DeviceID != want {
			t.Errorf("login device ID = %q, want %q", sent.DeviceID, want)
		}
	}
}

// The login device ID replaces the saved one upstream and in SelfSignedId, while offline players keep the
// identity their saved device gave them.
func TestSessionServerClaimsLoginDeviceID(t *testing.T) {
	const loginID = "cce5c55d799a14039c0f3ead28b87e53"
	profile := device.Profile{OS: protocol.DeviceWin32, Model: "Fixture", ID: "00112233445566778899aabbccddeeff"}
	for _, test := range []struct{ configured, want login.DeviceID }{{"", authcache.LoginDeviceID(profile)}, {loginID, loginID}} {
		server := &sessionServer{device: &profile, loginDeviceID: test.configured}
		downstream, err := server.newDownstream(testSessionConnect(t))
		if err != nil {
			t.Fatal(err)
		}
		data := downstream.ClientData()
		if data.DeviceID != test.want {
			t.Errorf("configured %q: login device ID = %q, want %q", test.configured, data.DeviceID, test.want)
		}
		if want := authcache.OfflineIdentity(profile, data.ThirdPartyName); downstream.identity != want {
			t.Errorf("configured %q: offline identity = %+v, want %+v", test.configured, downstream.identity, want)
		}
		assertSessionDialerSelfSignedID(t, downstream, login.DeriveSelfSignedID(data.ClientRandomID, string(test.want)))
	}
}

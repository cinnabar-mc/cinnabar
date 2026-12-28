package proxy

import (
	"encoding/binary"
	"encoding/json"
	"reflect"
	"testing"
	"testing/synctest"
	"time"

	"github.com/google/uuid"
	"github.com/hashimthearab/rust-mcbe/core/internal/bridgecontract"
	"github.com/sandertv/gophertunnel/minecraft/protocol"
	"github.com/sandertv/gophertunnel/minecraft/protocol/packet"
)

// A server can declare add-ons and experiments even when there are no archives to stream.
func TestSessionHandoffPreservesPackMetadataWithoutArchives(t *testing.T) {
	offer := &packet.ResourcePacksInfo{
		TexturePackRequired: true, HasAddons: true, HasScripts: true, ForceDisableVibrantVisuals: true,
		WorldTemplateUUID: uuid.MustParse("00112233-4455-6677-8899-aabbccddeeff"), WorldTemplateVersion: "2.0.0",
	}
	stack := &packet.ResourcePackStack{
		BaseGameVersion: "1.20.10", ExperimentsPreviouslyToggled: true, EditorPackTypes: 3,
		Experiments: []protocol.ExperimentData{{Name: "unknown_toggle", Enabled: true}, {Name: "other"}, {Name: "unknown_toggle"}},
	}
	var want any
	if err := json.Unmarshal(sessionFixture(t, "pack_metadata.json"), &want); err != nil {
		t.Fatal(err)
	}
	synctest.Test(t, func(t *testing.T) {
		client, frames, done := joinScriptedServer(t, scriptedNetwork{answers: answersEvery(time.Second, scriptedSettings, scriptedSuccess, offer, stack, scriptedStart)})
		defer func() { _ = client.Close(); <-done }()
		frame := <-frames
		if len(frame) < 5 || frame[0] != bridgecontract.SessionKindHandoff {
			t.Fatalf("expected handoff, got %q", frame)
		}
		var handoff struct {
			Metadata      any   `json:"pack_metadata"`
			Required      bool  `json:"packs_required"`
			StackRequired *bool `json:"stack_required"`
		}
		if err := json.Unmarshal(frame[5:5+binary.BigEndian.Uint32(frame[1:5])], &handoff); err != nil {
			t.Fatal(err)
		}
		if handoff.StackRequired == nil || *handoff.StackRequired {
			t.Fatal("required offer lost the stack's explicit false flag")
		}
		if !handoff.Required || !reflect.DeepEqual(handoff.Metadata, want) {
			t.Fatalf("required = %t, metadata = %+v, want true and %+v", handoff.Required, handoff.Metadata, want)
		}
	})
}

// Legacy web decoders reject even null or false values for unknown handoff fields.
func TestWebHandoffNegotiatesPackMetadata(t *testing.T) {
	for _, stream := range []SessionPackStream{{}, {Join: 1}, {Join: 2, PackMetadata: true}} {
		plan := sessionPlan{handoff: sessionHandoff{
			PacksRequired: true, StackRequired: new(false), PackMetadata: &bridgecontract.PackMetadata{},
		}}
		delivery := sessionPackDelivery{SessionPackStream: stream}
		if err := delivery.prepare(t.Context(), &plan); err != nil {
			t.Fatal(err)
		}
		frame, err := encodeSessionHandoff(plan.handoff, nil)
		if err != nil {
			t.Fatal(err)
		}
		var fields map[string]json.RawMessage
		if err := json.Unmarshal(frame[5:], &fields); err != nil {
			t.Fatal(err)
		}
		if string(fields["packs_required"]) != "true" {
			t.Error("lost required offer")
		}
		if stream.PackMetadata {
			if fields["pack_metadata"] == nil || string(fields["stack_required"]) != "false" {
				t.Errorf("missing negotiated metadata: %s", frame[5:])
			}
		} else if fields["pack_metadata"] != nil || fields["stack_required"] != nil {
			t.Errorf("legacy join %d: incompatible handoff %s", stream.Join, frame[5:])
		}
	}
}

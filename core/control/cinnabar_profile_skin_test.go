package control

import (
	"testing"

	"github.com/hashimthearab/rust-mcbe/core/internal/bridgecontract"
)

type skinAPI struct {
	fakeCinnabarAPI
	skins chan bridgecontract.CinnabarProfileSkin
}

// SetProfileSkin records each accepted update at the control boundary.
func (a *skinAPI) SetProfileSkin(skin bridgecontract.CinnabarProfileSkin) {
	a.skins <- skin
}

func TestCinnabarProfileSkinControl(t *testing.T) {
	api := &skinAPI{skins: make(chan bridgecontract.CinnabarProfileSkin, 8)}
	dir, _ := startCinnabarControl(t, api)
	call := func(params string) *responseError {
		return rpcError(t, exchange(t, dir, []byte(`{"jsonrpc":"2.0","id":1,"method":"`+bridgecontract.MethodCinnabarProfileSkin+`","params":`+params+`}`)))
	}
	for _, params := range []string{
		`{"png_base64":"iVBORw0KGgo="}`,
		`{"png_base64":"iVBORw0KGgo=","slim":null}`,
		`{"png_base64":"iVBORw0KGgo=","slim":true,"extra":1}`,
		`{"png_base64":"bad","slim":true}`,
		`{"slim":false}`,
	} {
		if err := call(params); err == nil || err.Code != -32602 {
			t.Fatalf("expected invalid params for %s, got %v", params, err)
		}
	}
	if err := call(`{"png_base64":"iVBORw0KGgo=","slim":false}`); err != nil {
		t.Fatal(err)
	}
	if len(api.skins) != 1 || <-api.skins != (bridgecontract.CinnabarProfileSkin{PNGBase64: "iVBORw0KGgo="}) {
		t.Fatal("expected only the valid classic skin")
	}
}

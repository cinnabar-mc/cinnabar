module github.com/cinnabar-mc/cinnabar/examples/dragonfly-extension

go 1.26.1

require (
	github.com/cinnabar-mc/cinnabar/tools/localserver v0.0.0
	github.com/df-mc/dragonfly v0.11.5
	github.com/google/uuid v1.6.0
)

require (
	github.com/andreburgaud/crypt2go v1.8.0 // indirect
	github.com/brentp/intintmap v0.0.0-20251106190759-56907b1f8479 // indirect
	github.com/cenkalti/backoff/v7 v7.0.0 // indirect
	github.com/cespare/xxhash/v2 v2.3.0 // indirect
	github.com/cinnabar-mc/protocolgen/generated/data v0.0.0-20261211002350-d975f478d816 // indirect
	github.com/coder/websocket v1.8.14 // indirect
	github.com/coreos/go-oidc/v3 v3.17.0 // indirect
	github.com/df-mc/go-nethernet v1.0.27-0.20261104184408-4c06b550759d // indirect
	github.com/df-mc/go-playfab/v2 v2.0.3 // indirect
	github.com/df-mc/go-xsapi/v2 v2.0.4-0.20261012072832-90ce120e31cd // indirect
	github.com/df-mc/goleveldb v1.1.9 // indirect
	github.com/df-mc/jsonc v1.0.5 // indirect
	github.com/df-mc/worldupgrader v1.0.22 // indirect
	github.com/go-gl/mathgl v1.2.0 // indirect
	github.com/go-jose/go-jose/v4 v4.1.9 // indirect
	github.com/golang/snappy v0.0.4 // indirect
	github.com/klauspost/compress v1.20.5 // indirect
	github.com/pion/datachannel v1.6.4 // indirect
	github.com/pion/dtls/v4 v4.0.3 // indirect
	github.com/pion/ice/v5 v5.0.0-rc.11.0.20261212222554-8f1ce9914e10 // indirect
	github.com/pion/interceptor v1.0.0-rc.1 // indirect
	github.com/pion/logging v0.2.4 // indirect
	github.com/pion/mdns/v2 v2.2.2 // indirect
	github.com/pion/randutil v0.1.0 // indirect
	github.com/pion/rtcp v1.2.20 // indirect
	github.com/pion/rtp v1.10.6 // indirect
	github.com/pion/sctp v1.12.1 // indirect
	github.com/pion/sdp/v3 v3.0.20 // indirect
	github.com/pion/srtp/v3 v3.1.3 // indirect
	github.com/pion/stun/v5 v5.0.0-rc.4 // indirect
	github.com/pion/transport/v5 v5.1.7 // indirect
	github.com/pion/turn/v6 v6.0.0-rc.2 // indirect
	github.com/pion/webrtc/v5 v5.0.0-rc.5 // indirect
	github.com/sandertv/go-raknet v1.15.2-0.20260705184311-0d1fd09e2cf6 // indirect
	github.com/sandertv/gophertunnel v1.62.0 // indirect
	github.com/segmentio/fasthash v1.0.3 // indirect
	github.com/tailscale/hujson v0.0.0-20260727124030-b80ff77dac4f // indirect
	github.com/wlynxg/anet v0.0.5 // indirect
	golang.org/x/crypto v0.53.0 // indirect
	golang.org/x/exp v0.0.0-20260611194520-c48552f49976 // indirect
	golang.org/x/mod v0.37.0 // indirect
	golang.org/x/net v0.56.0 // indirect
	golang.org/x/oauth2 v0.36.0 // indirect
	golang.org/x/sync v0.21.0 // indirect
	golang.org/x/sys v0.46.0 // indirect
	golang.org/x/text v0.38.0 // indirect
	golang.org/x/time v0.14.0 // indirect
)

replace github.com/cinnabar-mc/cinnabar/tools/localserver => ../../tools/localserver

replace github.com/df-mc/dragonfly => github.com/cinnabar-mc/dragonfly v0.0.0-20261214170737-b57eb7185eef

replace github.com/sandertv/gophertunnel => github.com/hashimthearab/gophertunnel v1.25.3-0.20261214035435-e7b7fc41c22c

replace github.com/sandertv/go-raknet => github.com/hashimthearab/go-raknet v1.15.1-0.20261108113906-d4f2a990a702

replace github.com/df-mc/go-nethernet => github.com/hashimthearab/go-nethernet v0.0.0-20261223052042-bd6f2619f326

replace (
	github.com/pion/dtls/v4 => github.com/lunar-bedrock/dtls/v4 v4.0.3-0.20261213183133-ba62b78c9d9f
	github.com/pion/sctp => github.com/lunar-bedrock/sctp v1.12.2-0.20261213055653-bf1bba54f4eb
	github.com/pion/turn/v6 => github.com/lunar-bedrock/turn/v6 v6.0.0-20261213213509-5b27251cf78a
	github.com/pion/webrtc/v5 => github.com/lunar-bedrock/webrtc/v5 v5.0.0-20261223025256-9ff1baff884e
)

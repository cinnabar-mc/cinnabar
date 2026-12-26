//! Bindings for a mod that relays every session packet.
wit_bindgen::generate!({
    path: [
        "../experience-sdk/wit/client/deps/server-experience",
        "../experience-sdk/wit/session",
        "wit",
    ],
    world: "cinnabar:extension/packet-mod@0.1.0",
    pub_export_macro: true,
    export_macro_name: "export_packet_mod",
});

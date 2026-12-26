//! Bindings for the packet callbacks of a component that also exports an ordinary world.
wit_bindgen::generate!({
    path: [
        "../experience-sdk/wit/client/deps/server-experience",
        "../experience-sdk/wit/session",
        "wit",
    ],
    world: "cinnabar:extension/packet-handler@0.1.0",
    pub_export_macro: true,
    export_macro_name: "export_packet_handler",
});

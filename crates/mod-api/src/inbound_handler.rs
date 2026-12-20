//! Bindings for `handle-inbound` and the holding it decides for.
wit_bindgen::generate!({
    path: [
        "../experience-sdk/wit/client/deps/server-experience",
        "../experience-sdk/wit/session",
        "wit",
    ],
    world: "cinnabar:extension/inbound-handler@0.1.0",
    generate_all,
    pub_export_macro: true,
    export_macro_name: "export_inbound_handler",
});

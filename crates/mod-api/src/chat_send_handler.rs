//! Bindings for only the `chat-send-handler` world. A component adds this handler to another
//! world's exports by implementing [`Guest`] and calling
//! `export_chat_send_handler!(MyMod with_types_in mod_api::chat_send_handler)` beside that
//! world's own export macro; packing combines both worlds.
wit_bindgen::generate!({
    path: [
        "../experience-sdk/wit/client/deps/server-experience",
        "../experience-sdk/wit/session",
        "wit",
    ],
    world: "cinnabar:extension/chat-send-handler@0.1.0",
    generate_all,
    pub_export_macro: true,
    export_macro_name: "export_chat_send_handler",
});

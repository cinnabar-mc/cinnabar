//! Launcher process, platform, persistence and background services without an engine dependency.

pub mod account_control;
pub mod accounts;
pub mod auth;
pub mod catalog;
pub mod catalog_art;
pub mod client_random_id;
pub mod core_process;
pub mod desktop;
pub mod hardware;
pub mod launcher_account;
pub mod launcher_core;
pub mod lifecycle;
pub mod local_worlds;
pub mod native_dialog;
pub mod ownership;
pub mod remote_images;
pub mod renderer_startup;
pub mod server_trust;
pub mod servers;
pub mod session_cleanup;
pub mod settings_storage;
pub mod settings_transfer;
pub mod shader_catalog;
pub mod sign_in_browser;
pub mod vanilla_music;
pub mod video_settings;

pub mod marketplace;
pub mod memory;
pub mod minecraft_import;
pub mod mod_library;
pub mod mod_updates;

pub mod cosmetics;

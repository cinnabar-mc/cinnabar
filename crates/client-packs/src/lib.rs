//! Compiles the resource packs one session applies: its blocks, items, glyphs, UI, entities,
//! environment and registries, for joins and live reloads. Builds for the browser client.

pub mod aim_assist;
pub mod block_entity_art;
pub mod compile_execution;
pub mod entity_texture_reload;
pub mod glyph_sheets;
pub mod host_memory;
pub mod item_icons;
#[cfg(any(test, feature = "test-support"))]
pub mod local_pack;
pub mod property_defaults;
pub mod reload_environment;
pub mod resource_packs;
pub mod session_registries;
#[cfg(any(test, feature = "test-support"))]
pub mod test_support;

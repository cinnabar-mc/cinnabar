#![project(id = "theforest", permissions(messaging, ui))]

use experience_sdk::{
    id,
    message::{BlockId, ItemId},
};

#[block(name = "Forest rock", texture = assets::ASSET_FOREST_PNG, hardness = 2.0)]
pub const FOREST_ROCK: BlockId = id!("theforest:forest_rock");

#[item(name = "Forest key", icon = assets::ASSET_FOREST_PNG, max_stack = 1)]
pub const FOREST_KEY: ItemId = id!("theforest:forest_key");

#[message(id = "theforest.ping", schema = 1, to_server)]
pub struct Ping {
    pub request: u32,
}

#[message(id = "theforest.pong", schema = 1, to_client, control)]
pub struct Pong {
    pub request: u32,
}

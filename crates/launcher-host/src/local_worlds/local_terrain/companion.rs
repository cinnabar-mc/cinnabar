//! The behaviour pack that answers a [`Bridge`](super::Bridge) from inside the server.

use std::{io, path::Path, time::Duration};

use launcher::local_worlds::packs::PackKind;
use mod_api::local_terrain::{
    DIMENSIONS, MAX_METADATA_BYTES, MAX_NAME_BYTES, MAX_QUERIES, MAX_STATE_BYTES, UNKNOWN,
};
use serde_json::json;

use super::{
    bridge::{EVENT, PART_BYTES, PREFIX, SYNC},
    queries::SILENCE,
};
use crate::local_worlds::{
    create_private_dir, packs,
    world::{WorldError, failed},
    write_private,
};

pub(super) const PACK_ID: &str = "8929357d-ccf6-4774-9688-5c1468842d80";
const MODULE_ID: &str = "53055615-99a2-47e6-9f13-a618be261b90";
const PACK_VERSION: [u32; 3] = [1, 0, 0];

/// Script API names by dimension number.
const DIMENSION_NAMES: [&str; DIMENSIONS] = ["overworld", "nether", "the_end"];
/// Blocks sampled in one server tick, across every query.
const CELLS_PER_TICK: u32 = 512;

/// Writes the pack, which accepts only messages carrying `nonce`, and lists it in the world.
pub(super) fn install(level: &Path, nonce: &str) -> Result<(), WorldError> {
    write(&packs::held_dir(level, PackKind::Behaviour, PACK_ID), nonce)
        .map_err(|error| failed(format!("write the terrain companion: {error}")))?;
    packs::list_held(level, PackKind::Behaviour, PACK_ID, PACK_VERSION)
}

/// Takes the pack out of a world that has it.
pub(super) fn remove(level: &Path) -> Result<(), WorldError> {
    if !packs::held_dir(level, PackKind::Behaviour, PACK_ID).exists() {
        return Ok(());
    }
    match packs::remove(level, PackKind::Behaviour, PACK_ID) {
        // An install cut short leaves files no list names, which no server loads.
        Err(WorldError::NotFound) => Ok(()),
        result => result,
    }
}

fn write(pack: &Path, nonce: &str) -> io::Result<()> {
    let manifest = json!({
        "format_version": 2,
        "header": {
            "name": "Cinnabar local terrain",
            "description": "Lets the client mods you allow read this world's blocks",
            "uuid": PACK_ID,
            "version": PACK_VERSION,
            "min_engine_version": [1, 26, 0],
        },
        "modules": [{
            "type": "script",
            "language": "javascript",
            "uuid": MODULE_ID,
            "version": PACK_VERSION,
            "entry": "scripts/main.js",
        }],
        "dependencies": [{ "module_name": "@minecraft/server", "version": "2.6.0" }],
    });
    let config = json!({
        "nonce": nonce,
        "prefix": PREFIX,
        "event": EVENT,
        "partBytes": PART_BYTES,
        "maxQueries": MAX_QUERIES,
        "maxNameBytes": MAX_NAME_BYTES,
        "maxStateBytes": MAX_STATE_BYTES,
        "maxMetadataBytes": MAX_METADATA_BYTES,
        "unknown": UNKNOWN,
        "dimensions": DIMENSION_NAMES,
        "cellsPerTick": CELLS_PER_TICK,
        // The server may tick at a fifth of its rate before the launcher counts it as silent.
        "reportTicks": ticks(SILENCE / 5),
        // Outlives a few missed syncs, then frees the chunks of a launcher that is gone.
        "syncTicks": ticks(SYNC * 8),
    });
    create_private_dir(&pack.join("scripts"))?;
    write_private(&pack.join("manifest.json"), manifest.to_string().as_bytes())?;
    write_private(
        &pack.join("scripts/config.js"),
        format!("export default {config};\n").as_bytes(),
    )?;
    write_private(
        &pack.join("scripts/main.js"),
        include_bytes!("companion.js"),
    )
}

/// `time` in whole server ticks.
fn ticks(time: Duration) -> u32 {
    (time.as_secs_f64() * f64::from(mod_api::BEDROCK_TICKS_PER_SECOND)) as u32
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::local_worlds::test_support::scratch;

    fn listed(level: &Path) -> Vec<String> {
        let packs = packs::read(level).expect("pack lists");
        packs.behaviour.into_iter().map(|pack| pack.id).collect()
    }

    /// Reinstalling renews the nonce and leaves the player's packs and their order alone.
    #[test]
    fn the_companion_joins_and_leaves_the_worlds_other_packs() {
        let level = scratch();
        let level = level.path();
        let other = json!({ "pack_id": MODULE_ID, "version": [4, 5, 6], "subpack": "kept" });
        let list = level.join("world_behavior_packs.json");
        std::fs::write(&list, json!([other]).to_string()).unwrap();

        remove(level).expect("nothing to remove");
        install(level, "first").expect("install");
        assert_eq!(listed(level), [PACK_ID, MODULE_ID]);

        packs::move_to(level, PackKind::Behaviour, PACK_ID, 1).unwrap();
        install(level, "second").expect("reinstall");
        assert_eq!(listed(level), [MODULE_ID, PACK_ID]);
        let config = packs::held_dir(level, PackKind::Behaviour, PACK_ID).join("scripts/config.js");
        let config = std::fs::read_to_string(config).unwrap();
        assert!(config.contains(r#""nonce":"second""#), "{config}");

        remove(level).expect("remove");
        let left: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&list).unwrap()).unwrap();
        assert_eq!(left, json!([other]));
        assert!(!packs::held_dir(level, PackKind::Behaviour, PACK_ID).exists());
    }

    /// A list the player edited by hand into something unreadable is never overwritten.
    #[test]
    fn an_unreadable_pack_list_is_left_alone() {
        let level = scratch();
        let list = level.path().join("world_behavior_packs.json");
        std::fs::write(&list, "{}").unwrap();
        assert!(install(level.path(), "nonce").is_err());
        assert_eq!(std::fs::read_to_string(&list).unwrap(), "{}");
    }
}

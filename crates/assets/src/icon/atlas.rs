//! The pinned item atlas's legacy spawn egg variant array.
//!
//! `description.spawn_egg.texture_index` selects a variant of a `textures/item_texture.json`
//! key, so a pack that ships no atlas still draws vanilla's legacy egg art. The generated table
//! binds those indices to the pinned pack's paths; the base icon carrier bakes the same paths,
//! and the egg mask in this array colours authored `base_color`/`overlay_color` eggs.

use std::sync::OnceLock;

use super::invalid;
use crate::AssetError;

const SOURCE_PATH: &str = "crates/assets/data/spawn-egg-atlas-1.26.60.json";
const SOURCE_BYTES: &[u8] = include_bytes!("../../data/spawn-egg-atlas-1.26.60.json");
const SCHEMA: u32 = 1;
const MAX_TEXTURES: usize = 256;
const MAX_PATH_BYTES: usize = 256;
/// SHA-256 of the pinned `textures/item_texture.json`; a pack bump fails closed until re-audited.
const ATLAS_SHA256: &str = "b203a6a4daef52efe98a1e7569a1b69ac7c1a08ca824e8556d141be34233107a";
/// Variants the pinned `spawn_egg` array declares, including its shared mask.
const TEXTURE_COUNT: usize = 60;

/// Validated legacy spawn egg variants in author-selected order.
#[derive(Debug)]
pub struct SpawnEggAtlas {
    key: Box<str>,
    textures: Box<[Box<str>]>,
    mask_index: usize,
}

impl SpawnEggAtlas {
    /// The item atlas key authored `texture` references name for these variants.
    #[must_use]
    pub fn key(&self) -> &str {
        &self.key
    }

    /// The path an authored `texture_index` names, if the pinned array holds it.
    #[must_use]
    pub fn path(&self, index: u32) -> Option<&str> {
        self.textures.get(index as usize).map(Box::as_ref)
    }

    /// The shared mask that authors colour with `base_color` and `overlay_color`.
    #[must_use]
    pub fn mask_path(&self) -> &str {
        &self.textures[self.mask_index]
    }

    /// The index of the shared mask inside [`Self::textures`].
    #[must_use]
    pub fn mask_index(&self) -> usize {
        self.mask_index
    }

    /// Number of legacy variants the pinned atlas declares.
    #[must_use]
    pub fn len(&self) -> usize {
        self.textures.len()
    }

    /// Whether the pinned atlas declares no legacy variant.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.textures.is_empty()
    }

    /// Every variant path in atlas order.
    #[must_use]
    pub fn textures(&self) -> &[Box<str>] {
        &self.textures
    }
}

/// Returns the checked-in array after validating it against the pinned pack identity.
///
/// The table is generated from the same samples as the icon carrier, so invalid or stale data is
/// a build error rather than a silent fallback.
pub fn spawn_egg_atlas() -> &'static SpawnEggAtlas {
    static ATLAS: OnceLock<SpawnEggAtlas> = OnceLock::new();
    ATLAS.get_or_init(|| parse(SOURCE_BYTES).expect("valid pinned spawn egg atlas"))
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct SpawnEggAtlasPayload {
    schema: u32,
    game_version: Box<str>,
    source_tag: Box<str>,
    source_commit: Box<str>,
    source_url: Box<str>,
    archive_sha256: Box<str>,
    atlas_sha256: Box<str>,
    coverage: Box<str>,
    atlas_key: Box<str>,
    mask_index: usize,
    textures: Box<[Box<str>]>,
}

/// Rejects stale provenance, noncanonical paths and a table without its shared mask.
fn parse(bytes: &[u8]) -> Result<SpawnEggAtlas, AssetError> {
    let table: SpawnEggAtlasPayload =
        serde_json::from_slice(bytes).map_err(|source| AssetError::Json {
            path: SOURCE_PATH.into(),
            source,
        })?;
    let pinned = crate::vanilla_source();
    let release = pinned
        .tag
        .trim_start_matches('v')
        .split('-')
        .next()
        .unwrap_or("");
    let game_version = release.split('.').take(3).collect::<Vec<_>>().join(".");
    let textures = table.textures;
    let mut paths = std::collections::BTreeSet::new();
    if table.schema != SCHEMA
        || table.game_version.as_ref() != game_version
        || table.source_tag.as_ref() != pinned.tag.as_ref()
        || table.source_commit.as_ref() != pinned.commit.as_ref()
        || table.source_url.as_ref()
            != format!(
                "https://github.com/Mojang/bedrock-samples/tree/{}",
                pinned.commit
            )
        || table.archive_sha256.as_ref() != pinned.sha256.as_ref()
        || !canonical_hash(&table.atlas_sha256)
        || table.atlas_sha256.as_ref() != ATLAS_SHA256
        || table.coverage.is_empty()
        || !canonical_key(&table.atlas_key)
        || textures.is_empty()
        || textures.len() > MAX_TEXTURES
        || textures.len() != TEXTURE_COUNT
        || table.mask_index >= textures.len()
        || !textures[table.mask_index].ends_with("/egg_mask")
    {
        return Err(invalid(
            "spawn egg atlas provenance or coverage is noncanonical",
        ));
    }
    for path in &textures {
        let parts = path.split('/');
        if path.len() > MAX_PATH_BYTES
            || !path.starts_with("textures/items/")
            || path.ends_with(".png")
            || path.ends_with(".tga")
            || path.bytes().any(|byte| {
                !(byte.is_ascii_lowercase() || byte.is_ascii_digit() || b"_-. /".contains(&byte))
            })
            || parts.clone().any(|part| matches!(part, "" | "." | ".."))
            || !paths.insert(path.as_ref())
        {
            return Err(invalid("spawn egg atlas path is noncanonical"));
        }
    }
    Ok(SpawnEggAtlas {
        key: table.atlas_key,
        textures,
        mask_index: table.mask_index,
    })
}

/// Whether `value` names one atlas key: a plain identifier segment set.
fn canonical_key(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= MAX_PATH_BYTES
        && value.bytes().all(|byte| {
            byte.is_ascii_lowercase() || byte.is_ascii_digit() || matches!(byte, b'_' | b'.' | b'-')
        })
}

/// Whether `value` is a lowercase SHA-256 digest.
fn canonical_hash(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn altered(change: impl FnOnce(&mut serde_json::Value)) -> Vec<u8> {
        let mut table = serde_json::from_slice(SOURCE_BYTES).unwrap();
        change(&mut table);
        serde_json::to_vec(&table).unwrap()
    }

    #[test]
    fn pinned_table_covers_legacy_variants_and_the_shared_mask() {
        let atlas = spawn_egg_atlas();
        assert_eq!(atlas.key(), "spawn_egg");
        assert_eq!(atlas.len(), 60);
        assert_eq!(atlas.path(3), Some("textures/items/egg_sheep"));
        assert_eq!(atlas.path(24), Some("textures/items/egg_rabbit"));
        assert_eq!(atlas.path(52), Some("textures/items/egg_agent"));
        assert_eq!(atlas.path(57), Some("textures/items/egg_ravager"));
        assert_eq!(atlas.mask_path(), "textures/items/egg_mask");
        assert!(atlas.path(60).is_none());
    }

    #[test]
    fn stale_or_noncanonical_tables_fail_closed() {
        for table in [
            altered(|table| table["schema"] = 2.into()),
            altered(|table| table["source_tag"] = "v0.0.0".into()),
            altered(|table| table["source_commit"] = "0".repeat(40).into()),
            altered(|table| table["archive_sha256"] = "0".repeat(64).into()),
            altered(|table| table["atlas_sha256"] = "not-a-digest".into()),
            altered(|table| table["atlas_sha256"] = "0".repeat(64).into()),
            altered(|table| table["atlas_key"] = "".into()),
            altered(|table| table["atlas_key"] = "Spawn Egg".into()),
            altered(|table| table["mask_index"] = 0.into()),
            altered(|table| {
                let textures = table["textures"].as_array_mut().unwrap();
                textures.push("textures/items/egg_extra".into());
            }),
            altered(|table| table["textures"][0] = "textures/items/../escape".into()),
            altered(|table| table["textures"][0] = "textures/items/egg_sheep.png".into()),
            altered(|table| {
                let first = table["textures"][0].clone();
                table["textures"][1] = first;
            }),
            altered(|table| {
                let textures = table["textures"].as_array_mut().unwrap();
                textures.remove(59);
            }),
        ] {
            assert!(parse(&table).is_err());
        }
    }
}

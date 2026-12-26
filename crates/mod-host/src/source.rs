//! Source admission shared by mod imports, metadata reads and instance preparation.

use crate::{
    MAX_COMPONENT_SOURCE_BYTES, ModGrants, ModHost, local_files,
    packet_mod::{self, OrdinaryPart},
};
use anyhow::{Result, ensure};
use sha2::{Digest, Sha256};
use std::{path::Path, time::Instant};

/// The binary forms accepted by the library; core reactors run on the packet host.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SourceKind {
    Component,
    Packet,
}

impl SourceKind {
    /// Classifies core reactors without executing their code; validation checks their ABI later.
    pub fn of(bytes: &[u8]) -> Self {
        if bytes.starts_with(b"\0asm\x01\0\0\0") || bytes.starts_with(b"(module") {
            Self::Packet
        } else {
            Self::Component
        }
    }

    /// The existing source ceiling for this host, independent of filename or claimed grants.
    pub fn byte_limit(self) -> usize {
        match self {
            Self::Component => MAX_COMPONENT_SOURCE_BYTES,
            Self::Packet => packet_mod::MAX_PACKET_MOD_BYTES,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ComponentKind {
    Frame,
    Packet,
    /// Ordinary callbacks and packet callbacks in one component.
    Both,
    Invalid,
}

/// Retains bounded admission facts to avoid recompiling unchanged registrations.
fn component_kind(bytes: &[u8]) -> ComponentKind {
    use std::{
        collections::BTreeMap,
        sync::{Mutex, PoisonError},
    };
    static CACHE: Mutex<BTreeMap<[u8; 32], ComponentKind>> = Mutex::new(BTreeMap::new());
    let identity: [u8; 32] = Sha256::digest(bytes).into();
    if let Some(kind) = CACHE
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .get(&identity)
    {
        return *kind;
    }
    let callbacks = || ModHost::validate_callbacks(bytes).is_ok();
    let kind = match packet_ordinary_part(bytes) {
        Ok(OrdinaryPart::Absent) => ComponentKind::Packet,
        // An optional part is left out unless all of it loads, its panel included.
        Ok(OrdinaryPart::Optional) if ModHost::validate_component(bytes).is_ok() => {
            ComponentKind::Both
        }
        Ok(OrdinaryPart::Optional) => ComponentKind::Packet,
        Ok(OrdinaryPart::Required) if callbacks() => ComponentKind::Both,
        Err(_) if callbacks() => ComponentKind::Frame,
        Ok(OrdinaryPart::Required) | Err(_) => ComponentKind::Invalid,
    };
    let mut cache = CACHE.lock().unwrap_or_else(PoisonError::into_inner);
    if cache.len() >= mod_api::MAX_LOADED_MODS {
        cache.pop_first();
    }
    cache.insert(identity, kind);
    kind
}

/// Detects packet runtimes independently of persisted permissions, including wrapped reactors.
pub fn is_packet_source(bytes: &[u8]) -> bool {
    SourceKind::of(bytes) == SourceKind::Packet || component_kind(bytes) == ComponentKind::Packet
}

/// Whether the source handles session packets, alone or beside ordinary callbacks.
pub fn handles_packets(bytes: &[u8]) -> bool {
    is_packet_source(bytes) || component_kind(bytes) == ComponentKind::Both
}

/// Recognizes a valid frame component that has no packet callbacks, without executing its
/// initialization or trusting grants.
pub fn is_frame_source(bytes: &[u8]) -> bool {
    SourceKind::of(bytes) == SourceKind::Component && component_kind(bytes) == ComponentKind::Frame
}

/// Reads one regular source, retaining the smaller component limit for ordinary mods.
pub fn read_source(path: &Path) -> Result<Vec<u8>> {
    let bytes = local_files::read(path, packet_mod::MAX_PACKET_MOD_BYTES)?;
    check_size(&bytes)?;
    Ok(bytes)
}

impl local_files::ObservationCache {
    /// Observes a mod source with the same classification and byte ceilings as imports.
    pub fn source(&mut self, path: &Path, now: Instant) -> Result<local_files::Snapshot> {
        let snapshot = self.read(path, packet_mod::MAX_PACKET_MOD_BYTES, now)?;
        check_size(&snapshot.bytes)?;
        Ok(snapshot)
    }
}

/// Validates a source without running it; larger reactors use the packet host's ABI and cache.
pub fn validate_source(bytes: &[u8]) -> Result<()> {
    check_size(bytes)?;
    match SourceKind::of(bytes) {
        SourceKind::Component => {
            ModHost::validate_component(bytes).or_else(
                |component_error| match packet_ordinary_part(bytes) {
                    Ok(OrdinaryPart::Required) => Err(component_error),
                    Ok(OrdinaryPart::Absent | OrdinaryPart::Optional) => Ok(()),
                    Err(packet_error) => {
                        Err(component_error
                            .context(format!("packet mod validation: {packet_error:#}")))
                    }
                },
            )
        }
        SourceKind::Packet => packet_ordinary_part(bytes).map(drop),
    }
}

/// Checks the packet world's ABI without executing guest code or granting a live instance, and
/// returns what the source says about ordinary callbacks.
fn packet_ordinary_part(bytes: &[u8]) -> Result<OrdinaryPart> {
    packet_mod::CompiledPacketMod::compile(
        bytes,
        &ModGrants {
            packets: true,
            wasi: true,
            ..Default::default()
        },
    )
    .map(|program| program.ordinary_part())
}

/// Applies the owning host's source ceiling even when bytes came from a captured snapshot.
pub(crate) fn check_size(bytes: &[u8]) -> Result<()> {
    ensure!(
        bytes.len() <= SourceKind::of(bytes).byte_limit(),
        "source exceeds byte limit"
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn released_frame_fixture_loads_with_stale_packet_authority() {
        let Some(path) = std::env::var_os("CINNABAR_FRAME_MOD_FIXTURE") else {
            eprintln!(
                "missing fixture: CINNABAR_FRAME_MOD_FIXTURE; skipping released frame admission"
            );
            return;
        };
        let path = Path::new(&path);
        let bytes = read_source(path).unwrap();
        let mut grants = crate::declarations_snapshot(&bytes)
            .unwrap()
            .requested
            .unwrap()
            .unwrap_or_default();
        grants.packets = true;
        grants.wasi = true;
        assert!(
            packet_mod::CompiledPacketMod::compile(&bytes, &grants).is_err(),
            "old grant-based routing rejects this frame component"
        );
        assert!(!is_packet_source(&bytes));
        grants.packets = false;
        grants.wasi = false;
        let host = ModHost::load_with_grants(path, grants).unwrap();
        assert!(host.is_active());
    }

    #[test]
    fn an_unrelated_packet_callback_name_leaves_an_ordinary_component_valid() {
        let bytes = wat::parse_str(
            r#"(component
                (core module $code (func (export "run")))
                (core instance $run (instantiate $code))
                (func (export "init") (canon lift (core func $run "run")))
                (func (export "frame") (canon lift (core func $run "run")))
                (func (export "on-batch") (canon lift (core func $run "run"))))"#,
        )
        .unwrap();
        validate_source(&bytes).unwrap();
        assert!(is_frame_source(&bytes) && !handles_packets(&bytes));
    }

    /// Leaves the combined fixture without its packet callbacks.
    const NO_TICK: (&str, &str) = (
        r#"(func (export "tick") (result (result"#,
        r#"(func (export "tock") (result (result"#,
    );
    /// Replaces the combined fixture's only ordinary import with its own function.
    const OWN_LABEL: [(&str, &str); 2] = [
        (
            r#"(import "cinnabar:extension/hud@0.1.0" (instance $hud
    (export "set-label" (func (param "text" string) (result (result (error string)))))))"#,
            "",
        ),
        (
            r#"(core func $set-label (canon lower (func $hud "set-label")
    (memory $mem) (realloc $realloc)))"#,
            r#"(core module $Label (func (export "set-label") (param i32 i32 i32)))
  (core instance $label (instantiate $Label))
  (alias core export $label "set-label" (core func $set-label))"#,
        ),
    ];

    /// The combined fixture with each `(from, to)` edit applied.
    fn combined(edits: &[(&str, &str)]) -> Vec<u8> {
        // A Windows checkout may use CRLF, which the multi-line edits would not match.
        let mut source = include_str!("packet_mod/tests/both.wat").replace("\r\n", "\n");
        for (from, to) in edits {
            assert_eq!(source.matches(from).count(), 1, "{from}");
            source = source.replace(from, to);
        }
        wat::parse_str(source).unwrap()
    }

    #[test]
    fn a_component_runs_wherever_one_of_its_callback_contracts_is_complete() {
        let no_init = (
            r#"(func (export "init") (canon lift (core func $main "init")))"#,
            "",
        );
        let other_frame = (
            r#"(func (export "frame") (canon lift (core func $main "frame")))"#,
            r#"(func (export "frame") (result u32) (canon lift (core func $main "tick")))"#,
        );
        let unknown_import = (
            "cinnabar:extension/hud@0.1.0",
            "cinnabar:extension/gone@0.1.0",
        );
        for (name, edits, expected) in [
            ("both", vec![], Some(ComponentKind::Both)),
            (
                "both without ordinary imports",
                OWN_LABEL.to_vec(),
                Some(ComponentKind::Both),
            ),
            (
                "no init",
                [&OWN_LABEL[..], &[no_init]].concat(),
                Some(ComponentKind::Packet),
            ),
            (
                "another frame",
                [&OWN_LABEL[..], &[other_frame]].concat(),
                Some(ComponentKind::Packet),
            ),
            ("no tick", vec![NO_TICK], Some(ComponentKind::Frame)),
            ("an ordinary import without frame", vec![other_frame], None),
            ("an unknown import", vec![unknown_import], None),
        ] {
            let bytes = combined(&edits);
            assert_eq!(
                validate_source(&bytes).is_ok(),
                expected.is_some(),
                "{name}"
            );
            let kind = component_kind(&bytes);
            assert_eq!(kind, expected.unwrap_or(ComponentKind::Invalid), "{name}");
        }
    }

    /// Classifying a mod leaves its panel bundle to the load, so a bundle is validated once. Only
    /// an optional ordinary part needs a valid one to count.
    #[test]
    fn classification_leaves_the_panel_bundle_to_the_load() {
        use wasm_encoder::{ComponentSection, CustomSection};
        let broken = "not JSON";
        let expected = ui::mod_panel::PanelBundle::parse(broken).unwrap_err();
        for (name, edits, kind) in [
            ("ordinary", vec![NO_TICK], ComponentKind::Frame),
            ("both", vec![], ComponentKind::Both),
            (
                "optional ordinary part",
                OWN_LABEL.to_vec(),
                ComponentKind::Packet,
            ),
        ] {
            let mut bytes = combined(&edits);
            CustomSection {
                name: mod_api::PANEL_BUNDLE_SECTION.into(),
                data: broken.as_bytes().into(),
            }
            .append_to_component(&mut bytes);
            assert_eq!(component_kind(&bytes), kind, "{name}");
            let path = Path::new("mod.wasm");
            let load = ModHost::load_snapshot_with_grants(path, &bytes, ModGrants::default());
            let error = load.err().expect("the bundle is invalid");
            assert_eq!(format!("{error:#}"), expected, "{name}");
        }
    }

    #[test]
    fn large_reactors_keep_their_own_limit_and_components_keep_the_smaller_limit() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("mod.wasm");
        let mut bytes = vec![0; MAX_COMPONENT_SOURCE_BYTES + 1];
        bytes[..8].copy_from_slice(b"\0asm\x01\0\0\0");
        std::fs::write(&path, &bytes).unwrap();
        assert_eq!(read_source(&path).unwrap(), bytes);
        let mut observations = local_files::ObservationCache::default();
        let now = Instant::now();
        assert_eq!(
            observations.source(&path, now).unwrap().bytes.as_ref(),
            bytes
        );
        bytes[..8].copy_from_slice(b"\0asm\x0d\0\x01\0");
        std::fs::write(&path, &bytes).unwrap();
        assert!(read_source(&path).is_err());
        assert!(
            observations
                .source(&path, now + local_files::CONTENT_REVALIDATION_INTERVAL)
                .is_err()
        );
        bytes[..8].copy_from_slice(b"\0asm\x01\0\0\0");
        assert!(
            validate_source(&bytes).is_err(),
            "size admission must not admit invalid reactors"
        );
    }
}

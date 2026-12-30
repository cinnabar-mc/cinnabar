use std::path::Path;

use sha2::{Digest, Sha256};

use super::{handoff_with_sizes, received_bytes};
use crate::session_wire::{
    CachedArchive, HandoffArchive, HandoffPack, HandoffPackReceiver, SessionHandoff,
};

/// Builds one cache reference to bytes written under the supplied trusted root.
fn cached_handoff(root: &Path, bytes: &[u8]) -> SessionHandoff {
    let mut handoff = handoff_with_sizes(&[bytes.len() as u64]);
    let path = root.join("archive.mcpack");
    std::fs::write(&path, bytes).unwrap();
    handoff.packs[0].cache = Some(CachedArchive {
        path,
        sha256: Sha256::digest(bytes).into(),
    });
    handoff
}

#[test]
fn cached_and_streamed_archives_keep_stack_order() {
    let root = tempfile::tempdir().unwrap();
    let root = root.path().canonicalize().unwrap();
    let mut handoff = cached_handoff(&root, b"first");
    handoff.packs.extend(handoff_with_sizes(&[3, 4]).packs);
    let last = root.join("last.mcpack");
    std::fs::write(&last, b"last").unwrap();
    handoff.packs[2].cache = Some(CachedArchive {
        path: last,
        sha256: Sha256::digest(b"last").into(),
    });
    let mut receiver = HandoffPackReceiver::new(&handoff, Some(&root)).unwrap();
    assert!(receiver.accept(0, b"first").is_err());
    assert!(receiver.accept(2, b"last").is_err());
    receiver.accept(1, b"mid").unwrap();
    assert!(receiver.is_complete());
    assert_eq!(
        received_bytes(receiver),
        [b"first".to_vec(), b"mid".to_vec(), b"last".to_vec()]
    );
}

#[test]
fn cached_archive_needs_no_pack_data() {
    let root = tempfile::tempdir().unwrap();
    let root = root.path().canonicalize().unwrap();
    let handoff = cached_handoff(&root, b"archive");
    let receiver = HandoffPackReceiver::new(&handoff, Some(&root)).unwrap();
    assert!(receiver.is_complete());
    assert_eq!(received_bytes(receiver), [b"archive".to_vec()]);
    assert!(HandoffPackReceiver::new(&handoff, None).is_err());
}

#[test]
fn cached_archive_rejects_missing_changed_and_non_file_content() {
    let root = tempfile::tempdir().unwrap();
    let root = root.path().canonicalize().unwrap();
    let mut handoff = cached_handoff(&root, b"archive");
    let path = handoff.packs[0].cache.as_ref().unwrap().path.clone();
    handoff.packs[0].size += 1;
    assert!(HandoffPackReceiver::new(&handoff, Some(&root)).is_err());
    handoff.packs[0].size -= 1;
    std::fs::write(&path, b"corrupt").unwrap();
    assert!(HandoffPackReceiver::new(&handoff, Some(&root)).is_err());
    std::fs::remove_file(&path).unwrap();
    assert!(HandoffPackReceiver::new(&handoff, Some(&root)).is_err());
    std::fs::create_dir(&path).unwrap();
    assert!(HandoffPackReceiver::new(&handoff, Some(&root)).is_err());
}

#[test]
fn cached_archive_rejects_relative_outside_and_parent_paths() {
    let parent = tempfile::tempdir().unwrap();
    let parent = parent.path().canonicalize().unwrap();
    let root = parent.join("cache");
    std::fs::create_dir(&root).unwrap();
    let mut handoff = cached_handoff(&root, b"archive");
    let outside = parent.join("outside.mcpack");
    std::fs::write(&outside, b"archive").unwrap();
    for path in [
        "archive.mcpack".into(),
        outside,
        root.join("../outside.mcpack"),
        parent.join("cache-other/archive.mcpack"),
    ] {
        handoff.packs[0].cache.as_mut().unwrap().path = path;
        assert!(HandoffPackReceiver::new(&handoff, Some(&root)).is_err());
    }
}

#[cfg(unix)]
#[test]
fn cached_archive_rejects_links_outside_the_cache() {
    let parent = tempfile::tempdir().unwrap();
    let parent = parent.path().canonicalize().unwrap();
    let root = parent.join("cache");
    std::fs::create_dir(&root).unwrap();
    let mut handoff = cached_handoff(&root, b"archive");
    std::fs::write(parent.join("outside.mcpack"), b"archive").unwrap();
    std::os::unix::fs::symlink(parent.join("outside.mcpack"), root.join("link.mcpack")).unwrap();
    std::os::unix::fs::symlink(&parent, root.join("linked-dir")).unwrap();
    for path in [
        root.join("link.mcpack"),
        root.join("linked-dir/outside.mcpack"),
    ] {
        handoff.packs[0].cache.as_mut().unwrap().path = path;
        assert!(HandoffPackReceiver::new(&handoff, Some(&root)).is_err());
    }
}

#[cfg(windows)]
#[test]
fn cached_archive_accepts_the_go_caches_folded_windows_path() {
    let root = tempfile::tempdir().unwrap();
    let root = root.path().canonicalize().unwrap();
    let mut handoff = cached_handoff(&root, b"archive");
    let reference = handoff.packs[0].cache.as_mut().unwrap();
    reference.path = reference.path.to_string_lossy().to_lowercase().into();
    assert!(
        HandoffPackReceiver::new(&handoff, Some(&root))
            .unwrap()
            .is_complete()
    );
}

/// Decodes the exact cached-pack JSON checked against the Go encoder.
#[test]
fn go_cached_pack_fixture_preserves_path_and_hash() {
    let pack: HandoffPack =
        serde_json::from_slice(include_bytes!("../../../fixtures/session/cached_pack.json"))
            .unwrap();
    assert_eq!(
        (pack.uuid.as_str(), pack.version.as_str(), pack.size),
        ("00112233-4455-6677-8899-aabbccddeeff", "1.0.0", 3)
    );
    let cache = pack.cache.expect("Go cache reference");
    assert_eq!(cache.path, Path::new("/cache/fixture.mcpack"));
    assert_eq!(cache.sha256, <[u8; 32]>::from(Sha256::digest(b"abc")));
}

/// Received archives stay resident for the session, so none may keep spare buffer capacity
/// from growing as its bytes were read or streamed.
#[test]
fn received_archives_retain_no_spare_capacity() {
    let root = tempfile::tempdir().unwrap();
    let root = root.path().canonicalize().unwrap();
    let cached = vec![7; 100_003];
    let mut handoff = cached_handoff(&root, &cached);
    handoff.packs.extend(handoff_with_sizes(&[70_001]).packs);
    let mut receiver = HandoffPackReceiver::new(&handoff, Some(&root)).unwrap();
    let streamed = vec![9; 70_001];
    for chunk in streamed.chunks(4_096) {
        receiver.accept(1, chunk).unwrap();
    }
    let archives = received_bytes(receiver);
    assert_eq!(archives, [cached, streamed]);
    for archive in &archives {
        assert_eq!(archive.capacity(), archive.len());
    }
}

/// A digest is exposed only for bytes this client checked, whichever way they arrived.
#[test]
fn received_archives_carry_only_digests_checked_here() {
    let root = tempfile::tempdir().unwrap();
    let root = root.path().canonicalize().unwrap();
    let mut handoff = cached_handoff(&root, b"cached");
    handoff.packs.extend(handoff_with_sizes(&[8, 7, 0]).packs);
    handoff.packs[1].sha256 = Some(Sha256::digest(b"declared").into());
    handoff.packs[3].sha256 = Some(Sha256::digest(b"").into());
    let mut receiver = HandoffPackReceiver::new(&handoff, Some(&root)).unwrap();
    receiver.accept(1, b"decl").unwrap();
    receiver.accept(1, b"ared").unwrap();
    receiver.accept(2, b"unknown").unwrap();
    let archives = receiver.into_archives().unwrap();
    let digests: Vec<_> = archives
        .iter()
        .map(|archive| archive.verified_sha256())
        .collect();
    let checked = |bytes: &[u8]| Some(<[u8; 32]>::from(Sha256::digest(bytes)));
    assert_eq!(
        digests,
        [checked(b"cached"), checked(b"declared"), None, checked(b"")]
    );
    let unwrapped = HandoffArchive::from(archives[0].to_vec());
    assert_eq!(unwrapped.verified_sha256(), None);
}

/// A digest that disagrees with the bytes still ends the join, for each declared source.
#[test]
fn both_declared_digests_of_a_cached_archive_are_enforced() {
    let root = tempfile::tempdir().unwrap();
    let root = root.path().canonicalize().unwrap();
    let mut handoff = cached_handoff(&root, b"archive");
    handoff.packs[0].sha256 = Some(Sha256::digest(b"archive").into());
    assert!(HandoffPackReceiver::new(&handoff, Some(&root)).is_ok());
    handoff.packs[0].sha256 = Some([0; 32]);
    assert!(HandoffPackReceiver::new(&handoff, Some(&root)).is_err());
    handoff.packs[0].sha256 = None;
    handoff.packs[0].cache.as_mut().unwrap().sha256 = [0; 32];
    assert!(HandoffPackReceiver::new(&handoff, Some(&root)).is_err());
}

#[test]
fn adjacent_cached_archives_are_verified_and_delivered_in_offer_order() {
    let root = tempfile::tempdir().unwrap();
    let root = root.path().canonicalize().unwrap();
    let mut handoff = cached_handoff(&root, b"first");
    let other = root.join("other");
    std::fs::create_dir(&other).unwrap();
    handoff
        .packs
        .extend(cached_handoff(&other, b"second").packs);
    let receiver = HandoffPackReceiver::new(&handoff, Some(&root)).unwrap();
    assert_eq!(
        received_bytes(receiver),
        [b"first".to_vec(), b"second".to_vec()]
    );
    handoff.packs[1].sha256 = Some([0; 32]);
    assert!(HandoffPackReceiver::new(&handoff, Some(&root)).is_err());
}

use std::io::{Cursor, Write};

use sha2::Digest;
use uuid::Uuid;
use zip::{ZipWriter, write::SimpleFileOptions};

use super::*;
use crate::{MAX_FILE_BYTES, crypto::ContentKey, parser::validate_archive_parts};

const PACK_ID: Uuid = Uuid::from_u128(0x0000_0000_0000_0000_0000_0000_0000_5a3e);
const PACK_KEY: &[u8; 32] = b"0123456789abcdefghijklmnopqrstuv";
const FILE_KEY: &str = "abcdefghijklmnopqrstuvwxyz012345";

/// Creates an in-memory archive from the requested file entries.
fn zip_files(files: &[(&str, &[u8])]) -> Vec<u8> {
    zip_versioned("[1,0,0]", files)
}

/// Builds a local archive whose version may carry a prerelease suffix.
fn zip_versioned(version: &str, files: &[(&str, &[u8])]) -> Vec<u8> {
    let manifest = format!(
        r#"{{"format_version":2,"header":{{"uuid":"{PACK_ID}","version":{version}}},"modules":[{{"type":"resources"}}],"subpacks":[{{"folder_name":"high","name":"High","memory_tier":1}}]}}"#
    );
    let mut writer = ZipWriter::new(Cursor::new(Vec::new()));
    for (path, bytes) in
        std::iter::once(("manifest.json", manifest.as_bytes())).chain(files.iter().copied())
    {
        writer
            .start_file(path, SimpleFileOptions::default())
            .unwrap();
        writer.write_all(bytes).unwrap();
    }
    writer.finish().unwrap().into_inner()
}

/// Validates an archive fixture with the chosen subpack and decryption key.
fn admit(archive: Vec<u8>, subpack: &str, key: Option<ContentKey>) -> ValidatedPack {
    validate_archive_parts(
        PACK_ID,
        crate::manifest::Version([1, 0, 0]),
        subpack,
        archive,
        key,
        None,
    )
    .unwrap()
    .0
}

/// Creates a validated stack with the chosen layers and rejection metadata.
fn stack(packs: Vec<ValidatedPack>, rejections: &[PackRejection]) -> ValidatedPackStack {
    ValidatedPackStack {
        packs: packs.into_boxed_slice(),
        rejections: rejections.into(),
        fingerprint: Default::default(),
    }
}

/// An archive whose language file is encrypted under [`FILE_KEY`], listed by an encrypted index.
fn encrypted_archive() -> Vec<u8> {
    encrypted_language(b"a=secret".to_vec())
}

/// Encrypts the supplied language file and its key index.
fn encrypted_language(mut lang: Vec<u8>) -> Vec<u8> {
    let index = format!(r#"{{"content":[{{"path":"texts/en_US.lang","key":"{FILE_KEY}"}}]}}"#);
    let contents = crate::crypto::tests::encrypted_index(PACK_KEY, index.as_bytes());
    crate::crypto::tests::encrypt(FILE_KEY.as_bytes(), &mut lang);
    zip_files(&[("contents.json", &contents), ("texts/en_US.lang", &lang)])
}

#[test]
fn repeated_encrypted_reads_share_one_decode_across_pack_clones() {
    let pack = admit(encrypted_archive(), "", ContentKey::new(PACK_KEY));
    let other = pack.clone();
    for reader in [&pack, &other, &pack, &other] {
        assert_eq!(
            reader
                .read_file("texts/en_US.lang")
                .unwrap()
                .unwrap()
                .as_ref(),
            b"a=secret"
        );
        assert_eq!(
            reader
                .file_fingerprint_with_limit("texts/en_US.lang", MAX_FILE_BYTES)
                .unwrap()
                .unwrap(),
            <[u8; 32]>::from(sha2::Sha256::digest(b"a=secret"))
        );
    }
    assert_eq!(
        pack.entry("texts/en_US.lang")
            .unwrap()
            .cached
            .reads
            .load(std::sync::atomic::Ordering::Relaxed),
        1
    );
}

/// Gives a fixture fresh entry identities within a chosen plaintext budget.
fn with_budget(mut pack: ValidatedPack, budget: usize) -> ValidatedPack {
    pack.reads = Arc::new(ReadCache::new(budget));
    for entry in Arc::get_mut(&mut pack.index).unwrap().files.values_mut() {
        entry.cached = pack.reads.entry();
    }
    pack
}

#[test]
fn concurrent_subscribers_share_encrypted_reads_and_fingerprints() {
    let pack = admit(encrypted_archive(), "", ContentKey::new(PACK_KEY));
    std::thread::scope(|scope| {
        for _ in 0..8 {
            let pack = pack.clone();
            scope.spawn(move || {
                for _ in 0..8 {
                    assert_eq!(
                        pack.read_file("texts/en_US.lang")
                            .unwrap()
                            .unwrap()
                            .as_ref(),
                        b"a=secret"
                    );
                    assert_eq!(
                        pack.file_fingerprint_with_limit("TEXTS/EN_US.LANG", MAX_FILE_BYTES)
                            .unwrap()
                            .unwrap(),
                        <[u8; 32]>::from(sha2::Sha256::digest(b"a=secret"))
                    );
                }
            });
        }
    });
    assert_eq!(
        pack.entry("texts/en_US.lang")
            .unwrap()
            .cached
            .reads
            .load(std::sync::atomic::Ordering::Relaxed),
        1
    );
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn nested_rayon_readers_share_one_large_encrypted_file() {
    let plain = vec![b'x'; 128 * 1024 + 1];
    let pack = admit(
        encrypted_language(plain.clone()),
        "",
        ContentKey::new(PACK_KEY),
    );
    let entry = Arc::clone(&pack.entry("texts/en_US.lang").unwrap().cached);
    // FIFO forces a nested join under the file lock to run its queued sibling read first.
    #[expect(deprecated, reason = "scope_fifo cannot order rayon::join jobs")]
    let pool = rayon::ThreadPoolBuilder::new()
        .num_threads(3)
        .breadth_first()
        .build()
        .unwrap();
    let start = std::sync::Barrier::new(pool.current_num_threads());
    let (done, results) = std::sync::mpsc::channel();
    pool.spawn_broadcast(move |_| {
        start.wait();
        let read = || pack.read_shared("texts/en_US.lang", MAX_FILE_BYTES);
        let _ = done.send(rayon::join(read, read));
    });
    for _ in 0..pool.current_num_threads() {
        let (left, right) = results
            .recv_timeout(std::time::Duration::from_secs(30))
            .expect("nested encrypted reads must complete");
        let bytes = left.unwrap().unwrap();
        assert_eq!(bytes.as_ref(), plain.as_slice());
        assert!(Arc::ptr_eq(&bytes, &right.unwrap().unwrap()));
    }
    assert_eq!(entry.reads.load(std::sync::atomic::Ordering::Relaxed), 1);
}

#[test]
fn eviction_preserves_bytes_and_keeps_fingerprints_without_reinflation() {
    let pack = with_budget(
        admit(
            zip_files(&[("a.txt", b"aaaa"), ("b.txt", b"bbbb"), ("c.txt", b"cccc")]),
            "",
            None,
        ),
        8,
    );
    for (path, expected) in [("a.txt", b"aaaa"), ("b.txt", b"bbbb"), ("c.txt", b"cccc")] {
        assert_eq!(pack.read_file(path).unwrap().unwrap().as_ref(), expected);
    }
    assert_eq!(
        pack.file_fingerprint_with_limit("a.txt", MAX_FILE_BYTES)
            .unwrap()
            .unwrap(),
        <[u8; 32]>::from(sha2::Sha256::digest(b"aaaa"))
    );
    let reads = &pack.entry("a.txt").unwrap().cached.reads;
    assert_eq!(reads.load(std::sync::atomic::Ordering::Relaxed), 1);
    assert_eq!(pack.read_file("a.txt").unwrap().unwrap().as_ref(), b"aaaa");
    assert_eq!(reads.load(std::sync::atomic::Ordering::Relaxed), 2);
    assert_eq!(pack.reads.retained_bytes(), 8);
}

#[test]
fn cached_and_uncached_encrypted_fingerprints_and_limits_match() {
    let cached = admit(encrypted_archive(), "", ContentKey::new(PACK_KEY));
    let uncached = with_budget(admit(encrypted_archive(), "", ContentKey::new(PACK_KEY)), 0);
    for path in ["texts/en_US.lang", "TEXTS/EN_US.LANG", "missing.json"] {
        for limit in [MAX_FILE_BYTES, 0, 7, 8, MAX_FILE_BYTES] {
            let baseline = uncached
                .entry(path)
                .map(|entry| {
                    uncached
                        .read_uncached(path, entry, limit)
                        .map(|bytes| <[u8; 32]>::from(sha2::Sha256::digest(&bytes)))
                })
                .transpose();
            assert_eq!(cached.file_fingerprint_with_limit(path, limit), baseline);
            assert_eq!(
                cached.file_fingerprint_with_limit(path, limit),
                uncached.file_fingerprint_with_limit(path, limit)
            );
            assert_eq!(
                cached.read_file_with_limit(path, limit),
                uncached.read_file_with_limit(path, limit)
            );
        }
    }
    assert_eq!(uncached.reads.retained_bytes(), 0);
}

#[test]
fn files_larger_than_the_budget_keep_only_their_hashes() {
    let pack = with_budget(admit(encrypted_archive(), "", ContentKey::new(PACK_KEY)), 2);
    for _ in 0..4 {
        assert!(
            pack.file_fingerprint_with_limit("texts/en_US.lang", MAX_FILE_BYTES)
                .unwrap()
                .is_some()
        );
    }
    assert_eq!(
        pack.entry("texts/en_US.lang")
            .unwrap()
            .cached
            .reads
            .load(std::sync::atomic::Ordering::Relaxed),
        1
    );
    assert_eq!(
        pack.read_file("texts/en_US.lang")
            .unwrap()
            .unwrap()
            .as_ref(),
        b"a=secret"
    );
    assert_eq!(
        pack.entry("texts/en_US.lang")
            .unwrap()
            .cached
            .reads
            .load(std::sync::atomic::Ordering::Relaxed),
        2
    );
    assert_eq!(pack.reads.retained_bytes(), 0);
}

#[test]
fn admission_preserves_the_archive_allocation() {
    let archive = zip_files(&[("test.txt", b"fixture")]);
    let allocation = archive.as_ptr();
    let pack = admit(archive, "", None);
    assert_eq!(pack.archive_bytes().as_ptr(), allocation);
}

#[test]
fn clones_and_composed_layers_reuse_admitted_paths_and_entries() {
    let archive = zip_files(&[("a.txt", b"root"), ("subpacks/high/A.txt", b"high")]);
    let player = stack(vec![admit(archive.clone(), "high", None)], &[]);
    let server = stack(vec![admit(archive, "high", None)], &[]);
    let original = &player.packs()[0];
    let other = &server.packs()[0];
    let entry = original.entry("a.txt").unwrap();
    assert!(!std::ptr::eq(entry, other.entry("a.txt").unwrap()));
    assert!(player.same_contents(&server));

    let cloned = original.clone();
    let composed = ValidatedPackStack::compose(&player, &server).unwrap();
    let joined = ValidatedPackStack::compose_session(&player, &server).unwrap();
    let top = joined.top_layers_of(&server);
    for pack in [
        &cloned,
        &composed.packs()[0],
        &joined.packs()[0],
        &top.packs()[0],
    ] {
        assert!(std::ptr::eq(entry, pack.entry("A.txt").unwrap()));
        assert_eq!(pack.files_under("").as_ref(), ["A.txt", "manifest.json"]);
        for (source, copy) in original.file_paths().zip(pack.file_paths()) {
            assert!(std::ptr::eq(source, copy));
        }
        assert_eq!(pack.read_file("a.txt").unwrap().unwrap().as_ref(), b"high");
    }
}

#[test]
fn composed_packs_release_decrypted_reads_with_the_last_owner() {
    let server = stack(
        vec![admit(encrypted_archive(), "", ContentKey::new(PACK_KEY))],
        &[],
    );
    let joined = ValidatedPackStack::compose_session(&stack(vec![], &[]), &server).unwrap();
    let path = "texts/en_US.lang";
    let bytes = server.packs()[0]
        .read_shared(path, MAX_FILE_BYTES)
        .unwrap()
        .unwrap();
    let payload = Arc::downgrade(&bytes);
    drop(bytes);
    drop(server);
    let cached = joined.packs()[0]
        .read_shared(path, MAX_FILE_BYTES)
        .unwrap()
        .unwrap();
    assert_eq!(&*cached, b"a=secret");
    assert!(Arc::ptr_eq(&cached, &payload.upgrade().unwrap()));
    drop(cached);
    drop(joined);
    assert!(payload.upgrade().is_none());
}

#[test]
#[cfg(feature = "handoff")]
fn stack_layers_and_composed_clones_share_the_admission_budget() {
    let files = [("a.txt".into(), b"fixture".to_vec())];
    let view = crate::test_support::layered_pack_view(&[&files, &files]);
    let layers = view.stack().packs();
    assert!(Arc::ptr_eq(&layers[0].reads, &layers[1].reads));
    let empty = stack(vec![], &[]);
    let composed = ValidatedPackStack::compose(view.stack(), &empty).unwrap();
    assert!(Arc::ptr_eq(&layers[0].reads, &composed.packs()[0].reads));
    for layer in composed.packs() {
        assert_eq!(
            layer.read_file("a.txt").unwrap().unwrap().as_ref(),
            b"fixture"
        );
    }
    for layer in layers {
        assert_eq!(
            layer.read_file("a.txt").unwrap().unwrap().as_ref(),
            b"fixture"
        );
        assert_eq!(
            layer
                .entry("a.txt")
                .unwrap()
                .cached
                .reads
                .load(std::sync::atomic::Ordering::Relaxed),
            1
        );
    }
}

#[test]
fn cold_reload_checks_only_the_requested_entry_and_keeps_archive_hashes_lazy() {
    let a = admit(zip_files(&[("a.txt", b"a"), ("extra.bin", b"1")]), "", None);
    let b = admit(zip_files(&[("a.txt", b"a"), ("extra.bin", b"2")]), "", None);
    assert!(a.known_same_reads(&a.clone()));
    assert!(!a.known_same_reads(&b));
    let different = stack(vec![admit(zip_files(&[("b.txt", b"b")]), "", None)], &[]);
    assert!(!stack(vec![a.clone()], &[]).same_contents(&different));
    assert_eq!(different.packs()[0].content_hash.computations(), 0);
    assert_eq!(
        a.file_fingerprint_with_limit("A.TXT", 1),
        b.file_fingerprint_with_limit("a.txt", 1)
    );
    for pack in [&a, &b] {
        assert_eq!(pack.content_hash.computations(), 0);
        assert_eq!(
            pack.index.files["extra.bin"]
                .cached
                .reads
                .load(std::sync::atomic::Ordering::Relaxed),
            0
        );
    }
}

// Separately received copies of one archive read identically, so either may stand for the other.
#[test]
fn separately_admitted_copies_of_one_archive_have_the_same_contents() {
    let files: &[(&str, &[u8])] = &[("a.txt", b"root"), ("subpacks/high/a.txt", b"high")];
    let first = stack(vec![admit(zip_files(files), "high", None)], &[]);
    let second = stack(vec![admit(zip_files(files), "high", None)], &[]);
    assert!(first.same_contents(&second));
    let encrypted = || {
        stack(
            vec![admit(encrypted_archive(), "", ContentKey::new(PACK_KEY))],
            &[],
        )
    };
    assert!(encrypted().same_contents(&encrypted()));
}

// Any difference a read could observe makes the stacks differ.
#[test]
fn any_observable_difference_makes_stacks_differ() {
    let base: &[(&str, &[u8])] = &[("a.txt", b"root"), ("subpacks/high/a.txt", b"high")];
    let reference = stack(vec![admit(zip_files(base), "high", None)], &[]);
    let mut skipped = reference.packs()[0].clone();
    skipped.skipped_entries += 1;
    assert!(!reference.packs()[0].known_same_reads(&skipped));
    let edited = stack(
        vec![admit(
            zip_files(&[("a.txt", b"ROOT"), ("subpacks/high/a.txt", b"high")]),
            "high",
            None,
        )],
        &[],
    );
    let other_subpack = stack(vec![admit(zip_files(base), "", None)], &[]);
    let rejected = stack(
        vec![admit(zip_files(base), "high", None)],
        &[PackRejection {
            stack_index: 1,
            reason: AdmissionError::InvalidZipFooter,
        }],
    );
    let doubled = stack(
        vec![
            admit(zip_files(base), "high", None),
            admit(zip_files(base), "high", None),
        ],
        &[],
    );
    for other in [&edited, &other_subpack, &rejected, &doubled] {
        assert!(!reference.same_contents(other));
        assert!(!other.same_contents(&reference));
    }
}

// The same archive bytes decrypted with a different per-file key read differently.
#[test]
fn a_different_file_key_makes_the_same_bytes_differ() {
    let reference = admit(encrypted_archive(), "", ContentKey::new(PACK_KEY));
    let mut rekeyed = admit(encrypted_archive(), "", ContentKey::new(PACK_KEY));
    rekeyed.keys = Arc::new(vec![
        ContentKey::new(b"vutsrqponmlkjihgfedcba9876543210").unwrap(),
    ]);
    let mut cloned = reference.clone();
    cloned.keys = Arc::clone(&rekeyed.keys);
    assert!(!reference.known_same_reads(&cloned));
    assert_ne!(
        reference.read_file("texts/en_US.lang").unwrap(),
        rekeyed.read_file("texts/en_US.lang").unwrap()
    );
    assert_ne!(reference.compile_identity(), rekeyed.compile_identity());
    assert!(!stack(vec![reference], &[]).same_contents(&stack(vec![rekeyed], &[])));
}

#[test]
#[cfg(feature = "handoff")]
fn admission_hashes_each_archive_once_and_composition_reuses_the_digests() {
    use sha2::{Digest, Sha256};
    let layers = [
        vec![("a.txt".into(), b"first".to_vec())],
        vec![("b.txt".into(), b"second".to_vec())],
    ];
    let view = crate::test_support::layered_pack_view(&[&layers[0], &layers[1]]);
    let admitted = view.stack();
    for pack in admitted.packs() {
        assert_eq!(pack.content_hash.computations(), 1);
    }
    let expected: crate::StackFingerprint = admitted
        .packs()
        .iter()
        .map(|pack| {
            (
                pack.pack_id().to_string(),
                pack.version().to_owned(),
                pack.sub_pack_name().to_owned(),
                Sha256::digest(&*pack.archive_bytes()).into(),
            )
        })
        .collect();
    let empty = crate::validate_handoff(protocol::ResourcePackHandoff::default());
    for _ in 0..3 {
        let composed = ValidatedPackStack::compose(&empty, admitted).unwrap();
        assert!(admitted.same_contents(&composed));
        assert_eq!(composed.fingerprint(), &expected);
        for (pack, clone) in admitted.packs().iter().zip(composed.packs()) {
            assert!(Arc::ptr_eq(&pack.content_hash, &clone.content_hash));
            assert!(Arc::ptr_eq(&pack.reads, &clone.reads));
            for path in pack.files_under("") {
                let bytes = clone.read_file(path).unwrap().unwrap();
                assert_eq!(
                    clone.file_fingerprint_with_limit(path, MAX_FILE_BYTES),
                    Ok(Some(Sha256::digest(&bytes).into()))
                );
            }
        }
    }
    assert_eq!(admitted.fingerprint(), &expected);
    for pack in admitted.packs() {
        assert_eq!(pack.content_hash.computations(), 1);
        for entry in pack.index.files.values() {
            assert_eq!(
                entry
                    .cached
                    .reads
                    .load(std::sync::atomic::Ordering::Relaxed),
                1
            );
        }
    }
}

/// Archives as the client receives them, each declared with its digest when `declared`.
#[cfg(feature = "handoff")]
fn received_stack(
    archives: &[(Uuid, Vec<u8>)],
    declared: bool,
) -> std::sync::Arc<ValidatedPackStack> {
    use protocol::session_wire::{
        HandoffPack, HandoffPackReceiver, PackContentKey, SessionHandoff,
    };
    let handoff = SessionHandoff {
        packs: archives
            .iter()
            .map(|(id, bytes)| HandoffPack {
                sha256: declared.then(|| sha2::Sha256::digest(bytes).into()),
                uuid: id.to_string(),
                version: "1.0.0".into(),
                sub_pack: String::new(),
                content_key: PackContentKey::new(Vec::new()),
                size: bytes.len() as u64,
                cache: None,
            })
            .collect(),
        ..Default::default()
    };
    let mut receiver = HandoffPackReceiver::new(&handoff, None).unwrap();
    for (index, (_, bytes)) in archives.iter().enumerate() {
        if !bytes.is_empty() {
            receiver.accept(index as u32, bytes).unwrap();
        }
    }
    let received = receiver.into_archives().unwrap();
    crate::validate_handoff(protocol::ResourcePackHandoff::from_archives(
        archives
            .iter()
            .zip(received)
            .map(|((id, _), archive)| {
                protocol::ResourcePackArchive::unencrypted(
                    *id,
                    "1.0.0".into(),
                    String::new(),
                    archive,
                )
            })
            .collect(),
    ))
}

/// Reusing the received digest leaves every identity as hashing the admitted bytes gives it. A
/// ZIP comment is stripped at admission, so that archive must be hashed again.
#[test]
#[cfg(feature = "handoff")]
fn received_digests_are_reused_only_for_unchanged_archives() {
    let plain = zip_files(&[("a.txt", b"plain")]);
    let bare = zip_files(&[("b.txt", b"commented")]);
    let mut commented = bare.clone();
    let comment_len = commented.len() - 2;
    commented[comment_len..].copy_from_slice(&7u16.to_le_bytes());
    commented.extend_from_slice(b"comment");
    let archives = [
        (Uuid::from_u128(1), commented.clone()),
        (Uuid::from_u128(2), Vec::new()),
        (Uuid::from_u128(3), plain.clone()),
        (Uuid::from_u128(3), bare.clone()),
    ];
    let reused = received_stack(&archives, true);
    let hashed = received_stack(&archives, false);
    let computations = |stack: &ValidatedPackStack| {
        let packs = stack.packs().iter();
        packs
            .map(|pack| pack.content_hash.computations())
            .collect::<Vec<_>>()
    };
    assert_eq!(computations(&reused), [0, 1]);
    assert_eq!(computations(&hashed), [1, 1]);
    assert_eq!(reused.rejections().len(), 2);
    assert!(reused.same_contents(&hashed));
    let digests: Vec<[u8; 32]> = reused.fingerprint().iter().map(|entry| entry.3).collect();
    assert_eq!(
        digests,
        [
            <[u8; 32]>::from(sha2::Sha256::digest(&plain)),
            sha2::Sha256::digest(&bare).into(),
        ]
    );
    for (reused, hashed) in reused.packs().iter().zip(hashed.packs()) {
        assert_eq!(reused.compile_identity(), hashed.compile_identity());
    }
    assert_eq!(computations(&reused), [0, 1]);
}

#[test]
fn keyed_jsonc_reads_keep_the_previous_plaintext_selection() {
    for body in [
        br#"{"a":1,"a":2,"number":1.0000000000000002}"#.as_slice(),
        b"\xef\xbb\xbf{/* comment */\"text\":\"\xff\",\"a\":[1,],}",
        b"{\"ignored\":1e309}",
        b"{} {}",
        b"{,}",
    ] {
        let index = format!(r#"{{"content":[{{"path":"test.json","key":"{FILE_KEY}"}}]}}"#);
        let mut ciphertext = body.to_vec();
        crate::crypto::tests::encrypt(FILE_KEY.as_bytes(), &mut ciphertext);
        for raw in [body, ciphertext.as_slice()] {
            let mut decrypted = raw.to_vec();
            ContentKey::new(FILE_KEY.as_bytes())
                .unwrap()
                .decrypt(&mut decrypted);
            let expected = if pack_json::normalize_jsonc(&decrypted).is_none()
                && pack_json::normalize_jsonc(raw).is_some()
            {
                raw
            } else {
                &decrypted
            };
            let pack = admit(
                zip_files(&[("contents.json", index.as_bytes()), ("test.json", raw)]),
                "",
                ContentKey::new(PACK_KEY),
            );
            assert_eq!(
                pack.read_file("test.json").unwrap().unwrap().as_ref(),
                expected
            );
        }
    }
}

#[test]
fn compile_identity_tracks_admitted_paths_and_is_stable_across_admissions() {
    let bytes = zip_files(&[("a.txt", b"a"), ("b.txt", b"b")]);
    let original = admit(bytes.clone(), "", None);
    let clone = original.clone();
    assert!(clone.compile_identity.get().is_none());
    let identity = original.compile_identity();
    assert_eq!(clone.compile_identity.get(), Some(&identity));
    assert_eq!(identity, admit(bytes.clone(), "", None).compile_identity());
    let mut changed = admit(bytes.clone(), "", None);
    Arc::get_mut(&mut changed.index)
        .unwrap()
        .files
        .remove("a.txt");
    assert_ne!(original.compile_identity(), changed.compile_identity());
    let mut reordered = admit(bytes, "", None);
    Arc::get_mut(&mut reordered.index)
        .unwrap()
        .file_order
        .reverse();
    assert_ne!(original.compile_identity(), reordered.compile_identity());
}

// A kept idle stack held up to its whole read budget of inflated payloads beside its archives.
#[test]
fn released_reads_free_their_payloads_and_inflate_again_with_the_same_hash() {
    let pack = admit(zip_files(&[("a.txt", b"aaaa")]), "", None);
    assert_eq!(pack.read_file("a.txt").unwrap().unwrap().as_ref(), b"aaaa");
    assert!(
        pack.reads.retained_bytes() >= 4,
        "the read and manifest stay resident"
    );
    let bytes = pack
        .reads
        .read(&pack.entry("a.txt").unwrap().cached, || {
            panic!("the payload is already cached")
        })
        .unwrap();
    let payload = std::sync::Arc::downgrade(&bytes);
    drop(bytes);
    let stack = ValidatedPackStack {
        packs: vec![pack.clone()].into(),
        rejections: Box::default(),
        fingerprint: std::sync::OnceLock::new(),
    };
    let released = stack.take_cached_reads();
    assert_eq!(pack.reads.retained_bytes(), 0);
    assert!(
        payload.upgrade().is_some(),
        "detaching does not destroy payloads on the frame"
    );
    drop(released);
    assert!(payload.upgrade().is_none());
    let reads = &pack.entry("a.txt").unwrap().cached.reads;
    assert_eq!(pack.read_file("a.txt").unwrap().unwrap().as_ref(), b"aaaa");
    assert_eq!(reads.load(std::sync::atomic::Ordering::Relaxed), 2);
    assert_eq!(
        pack.file_fingerprint_with_limit("a.txt", MAX_FILE_BYTES)
            .unwrap()
            .unwrap(),
        <[u8; 32]>::from(sha2::Sha256::digest(b"aaaa"))
    );
}

/// One pack of `id` at `version` whose files are `files`, as a stack of its own.
#[cfg(feature = "handoff")]
fn offered(
    id: u128,
    version: [u32; 3],
    subpack: &str,
    files: &[(&str, &[u8])],
) -> std::sync::Arc<ValidatedPackStack> {
    let id = Uuid::from_u128(id);
    let manifest = format!(
        r#"{{"format_version":2,"header":{{"uuid":"{id}","version":{version:?}}},"modules":[{{"type":"resources"}}],"subpacks":[{{"folder_name":"high","name":"High","memory_tier":1}}]}}"#
    );
    let mut writer = ZipWriter::new(Cursor::new(Vec::new()));
    let manifest = std::iter::once(("manifest.json", manifest.as_bytes()));
    for (path, bytes) in manifest.chain(files.iter().copied()) {
        writer
            .start_file(path, SimpleFileOptions::default())
            .unwrap();
        writer.write_all(bytes).unwrap();
    }
    crate::validate_handoff(protocol::ResourcePackHandoff::from_archives(vec![
        protocol::ResourcePackArchive::unencrypted(
            id,
            version.map(|part| part.to_string()).join("."),
            subpack.into(),
            writer.finish().unwrap().into_inner(),
        ),
    ]))
}

/// The text the top layer of `path` holds.
#[cfg(feature = "handoff")]
fn top_text(stack: &ValidatedPackStack, path: &str) -> String {
    let mut layers = stack.packs().iter().rev();
    let bytes = layers.find_map(|pack| pack.read_file(path).unwrap());
    String::from_utf8(bytes.unwrap().into_vec()).unwrap()
}

#[test]
#[cfg(feature = "handoff")]
fn an_installed_copy_takes_the_offered_packs_place_and_no_more() {
    let base = offered(
        1,
        [1, 1, 31],
        "",
        &[("a.txt", b"server"), ("b.txt", b"server")],
    );
    let top = offered(2, [1, 0, 0], "", &[("b.txt", b"server top")]);
    let server = ValidatedPackStack::compose(&base, &top).unwrap();
    let files: &[(&str, &[u8])] = &[("a.txt", b"player"), ("b.txt", b"player")];
    for (id, version, replaces) in [
        (1, [1, 1, 31], true),
        (1, [1, 1, 32], false),
        (1, [1, 1, 30], false),
        (3, [1, 1, 31], false),
    ] {
        let player = offered(id, version, "", files);
        let stack = ValidatedPackStack::compose_session(&player, &server).unwrap();
        let expected = if replaces { "player" } else { "server" };
        assert_eq!(top_text(&stack, "a.txt"), expected, "{id} {version:?}");
        assert_eq!(top_text(&stack, "b.txt"), "server top");
        assert_eq!(stack.packs().len(), if replaces { 2 } else { 3 });
        let own = stack.top_layers_of(&server);
        assert!(
            own.same_contents(&server),
            "the server's layers stay its own"
        );
    }
}

#[test]
#[cfg(feature = "handoff")]
fn an_installed_copy_is_read_through_the_servers_subpack() {
    let server = offered(1, [1, 0, 0], "high", &[("a.txt", b"server")]);
    let files: &[(&str, &[u8])] = &[("a.txt", b"root"), ("subpacks/high/a.txt", b"high")];
    let player = offered(1, [1, 0, 0], "", files);
    let stack = ValidatedPackStack::compose_session(&player, &server).unwrap();
    assert_eq!(top_text(&stack, "a.txt"), "high");
    assert_eq!(stack.packs()[0].sub_pack_name(), "high");
}

#[test]
fn an_encrypted_offer_keeps_the_servers_copy() {
    let server = stack(
        vec![admit(encrypted_archive(), "", ContentKey::new(PACK_KEY))],
        &[],
    );
    let player = stack(
        vec![admit(zip_files(&[("a.txt", b"player")]), "", None)],
        &[],
    );
    let composed = ValidatedPackStack::compose_session(&player, &server).unwrap();
    assert_eq!(composed.packs().len(), 2);
    assert!(!composed.packs()[1].contains("a.txt"));
}

#[test]
fn bounded_shared_reads_alias_without_hashing_until_requested() {
    let pack = admit(zip_files(&[("a.txt", b"shared")]), "", None);
    let entry = &pack.index.files["a.txt"].cached;
    let a = pack.read_shared("a.txt", 6).unwrap().unwrap();
    let b = pack.clone().read_shared("A.TXT", 6).unwrap().unwrap();
    assert!(Arc::ptr_eq(&a, &b));
    assert_eq!(
        pack.read_shared("a.txt", 5),
        Err(AdmissionError::FileTooLarge)
    );
    assert!(entry.fingerprint.get().is_none());
    let digest = pack
        .file_fingerprint_with_limit("a.txt", 6)
        .unwrap()
        .unwrap();
    assert_eq!(entry.fingerprint.get(), Some(&Ok(digest)));
}

#[test]
#[cfg(feature = "handoff")]
fn pack_identity_matches_local_prereleases_only_to_the_same_prerelease() {
    for (local, offered, substitutes) in [
        ("1.0", "1.0.0+build", true),
        ("1.0.0", "1.0.0-beta", false),
        ("1.0.0-beta", "1.0.0", false),
        ("1.0.0-beta+local", "1.0.0-beta+server", true),
        ("1.0.0-beta", "1.0.0-rc", false),
    ] {
        let player = stack(
            vec![admit(
                zip_versioned(&format!(r#""{local}""#), &[("a.txt", b"local")]),
                "",
                None,
            )],
            &[],
        );
        let server = crate::validate_handoff(protocol::ResourcePackHandoff::from_archives(vec![
            protocol::ResourcePackArchive::unencrypted(
                PACK_ID,
                offered.into(),
                "high".into(),
                zip_files(&[("a.txt", b"server")]),
            ),
        ]));
        let composed = ValidatedPackStack::compose_session(&player, &server).unwrap();
        assert_eq!(
            top_text(&composed, "a.txt"),
            if substitutes { "local" } else { "server" },
            "{local} vs {offered}"
        );
        assert_eq!(composed.packs().len(), if substitutes { 1 } else { 2 });
    }
}

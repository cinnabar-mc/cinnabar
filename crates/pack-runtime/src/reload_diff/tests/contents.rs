//! Complete content dependencies for subscribers that defer their reads.

use super::*;

#[test]
fn contents_only_dependencies_detect_changed_large_member_tails() {
    const MEMBER_BYTES: usize = 67_108_865;
    let path = "textures/complete.bin";
    let mut payload = vec![0x5a; MEMBER_BYTES];
    payload[MEMBER_BYTES - 8..].copy_from_slice(b"end-data");
    let before = crate::test_support::stored_stack(&[(path, &payload), ("unwatched.bin", b"old")]);
    assert_eq!(before.packs()[0].file_size(path), Some(MEMBER_BYTES as u64));
    assert_eq!(
        before.packs()[0].read_file(path).unwrap().unwrap().as_ref(),
        payload
    );
    let mut dependencies = Dependencies::default();
    compile(Subscriber::Ui, &before, &mut dependencies, |view| {
        view.track_contents("textures/");
    });
    assert_eq!(
        dependencies[&Subscriber::Ui],
        BTreeSet::from([PackDependency::Contents("textures/".into())])
    );
    let previous = Previous {
        admission: PackAdmission::Validated(before.clone()),
        dependencies,
    };
    {
        let unchanged =
            crate::test_support::stored_stack(&[(path, &payload), ("unwatched.bin", b"new")]);
        assert!(!before.same_contents(&unchanged));
        assert_eq!(
            unchanged.packs()[0]
                .read_file(path)
                .unwrap()
                .unwrap()
                .as_ref(),
            payload
        );
        assert!(
            !Changes::between(
                &unchanged,
                Some((&previous.admission, &previous.dependencies))
            )
            .ui,
            "unchanged complete content reuses the subscriber across an unrelated archive edit"
        );
    }
    payload[MEMBER_BYTES - 1] ^= 1;
    let changed = crate::test_support::stored_stack(&[(path, &payload), ("unwatched.bin", b"new")]);
    assert!(!before.same_contents(&changed));
    assert_eq!(
        changed.packs()[0].file_size(path),
        Some(MEMBER_BYTES as u64)
    );
    assert_eq!(
        changed.packs()[0]
            .read_file(path)
            .unwrap()
            .unwrap()
            .as_ref(),
        payload
    );
    assert!(
        Changes::between(
            &changed,
            Some((&previous.admission, &previous.dependencies))
        )
        .ui,
        "changed tail bytes must invalidate a contents-only dependency"
    );
}

/// Compare against independent directory scans, including repeated matches in dependency order.
#[test]
fn overlapping_prefixes_replay_the_naive_fingerprint_in_one_walk() {
    let stack = stack(&[
        ("textures/c.bin", b"c"),
        ("Textures/Blocks/B.bin", b"b"),
        ("textures/blocks/a.bin", b"a"),
        ("textures/blocks/More/D.bin", b"d"),
        ("ui/icon.bin", b"icon"),
    ]);
    let pack = &stack.packs()[0];
    let inputs = [
        "",
        "TeX",
        "TEXTURES/",
        "textures/",
        "textures/b",
        "textures/BLOCKS/",
        "textures/blocks/a.bin",
        "missing/",
    ]
    .into_iter()
    .map(|prefix| PackDependency::Contents(prefix.into()))
    .collect::<BTreeSet<_>>();
    let trie = PrefixTrie::new(&inputs);
    let mut visits = 0;
    let layer = Layer {
        pack,
        trie: &trie,
        matches: trie.matches(pack.file_paths().inspect(|_| visits += 1)),
    };
    assert_eq!(visits, pack.file_paths().count());
    let mut naive = Sha256::new();
    for input in &inputs {
        let PackDependency::Contents(prefix) = input else {
            unreachable!()
        };
        let expected = pack.files_under_any_case(prefix);
        assert!(layer.paths(prefix).eq(expected.iter().copied()));
        for &path in &expected {
            naive.update([2]);
            hash_part(&mut naive, path.as_bytes());
            let digest = pack
                .file_fingerprint_with_limit(path, u64::MAX)
                .unwrap()
                .unwrap();
            hash_part(&mut naive, &digest);
        }
    }
    let expected: [u8; 32] = Sha256::digest(naive.finalize()).into();
    assert_eq!(dependency_fingerprint(&stack, &inputs), expected);
}

#[test]
fn subscribers_share_prefixes_but_listings_still_match_exact_case() {
    let before = stack(&[("ui/menu.json", b"same"), ("UI/Menu.bin", b"old")]);
    let after = stack(&[("ui/menu.json", b"same"), ("UI/Other.bin", b"new")]);
    let dependencies = Dependencies::from([
        (
            Subscriber::Entities,
            BTreeSet::from([PackDependency::Contents("Ui/".into())]),
        ),
        (
            Subscriber::Ui,
            BTreeSet::from([PackDependency::Directory("ui/".into())]),
        ),
        (
            Subscriber::Glyphs,
            BTreeSet::from([PackDependency::DirectoryWithSuffixes {
                prefix: "UI/".into(),
                suffixes: vec![".bin".into()],
            }]),
        ),
    ]);
    let admission = PackAdmission::Validated(before);
    let changes = Changes::between(&after, Some((&admission, &dependencies)));
    assert!(changes.entities && changes.glyphs);
    assert!(!changes.ui);
}

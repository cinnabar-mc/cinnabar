use super::*;
use mod_host::{ModGrants, ModHost};

/// A sound handler that cancels every sound, named by its signed identity.
fn host(directory: &std::path::Path, id: Option<&str>) -> ModHost {
    let path = directory.join(format!("file-{}.wat", id.unwrap_or("unnamed")));
    let source = include_str!("../../../../mod-host/src/tests/sound.wat")
        .replace("$BODY", "")
        .replace("$LOOPING", "local.get 6")
        .replace("$CANCELLED", "i32.const 1");
    std::fs::write(&path, source).unwrap();
    let mut host = ModHost::load_with_grants(
        &path,
        ModGrants {
            audio: true,
            ..Default::default()
        },
    )
    .unwrap();
    host.set_signed_id(id.map(Into::into));
    host
}

fn policy(revision: u64, mods: &[&str]) -> ServerPolicy {
    ServerPolicy {
        revision,
        disabled_mods: mods.iter().map(|id| (*id).to_owned()).collect(),
        ..Default::default()
    }
}

/// The mods that handle a sound this frame, in load order.
fn handling(hosts: &ModHosts) -> Vec<bool> {
    (0..hosts.host_count())
        .map(|index| hosts.host(index).is_active() && hosts.host(index).has_sound_handler())
        .collect()
}

#[test]
fn only_named_mods_stop_until_the_server_allows_them_again() {
    let directory = tempfile::tempdir().unwrap();
    let mut hosts = ModHosts::new(
        host(directory.path(), Some("example.a")),
        vec![
            host(directory.path(), Some("example.b")),
            host(directory.path(), None),
        ],
    );
    assert!(!hosts.apply_server_policy(&ServerPolicy::default()));
    assert_eq!(handling(&hosts), [true; 3]);

    let first = policy(1, &["example.a", "file-unnamed", "unnamed", "absent"]);
    assert!(hosts.apply_server_policy(&first));
    assert_eq!(handling(&hosts), [false, true, true]);
    assert!(!hosts.apply_server_policy(&first), "a repeat stops nothing");

    assert!(hosts.apply_server_policy(&policy(2, &["example.b"])));
    assert_eq!(handling(&hosts)[1..], [false, true]);
    assert!(hosts.host(0).is_recovering(), "it restarts next frame");

    hosts.push(host(directory.path(), Some("example.b")));
    assert!(
        hosts.apply_server_policy(&policy(2, &["example.b"])),
        "a mod loaded after the snapshot stops before its first frame"
    );
    assert!(hosts.host(3).is_server_disabled());

    assert!(!hosts.apply_server_policy(&ServerPolicy::default()));
    assert!((0..4).all(|index| hosts.host(index).is_active()));
}

#[test]
fn each_mod_reads_only_its_own_modules() {
    let directory = tempfile::tempdir().unwrap();
    let mut hosts = ModHosts::new(
        host(directory.path(), Some("example.a")),
        vec![
            host(directory.path(), Some("example.b")),
            host(directory.path(), None),
        ],
    );
    let mut sent = policy(7, &[]);
    sent.disabled_features = ["cinnabar:zoom", "cinnabar:freelook"]
        .map(String::from)
        .into();
    sent.disabled_modules = [
        ("example.a".to_owned(), ["z", "a"].map(String::from).into()),
        ("example.c".to_owned(), ["secret".to_owned()].into()),
    ]
    .into();
    sent.reason = Some("Ranked".into());
    assert!(!hosts.apply_server_policy(&sent));
    let expected = [vec!["a", "z"], vec![], vec![]];
    for (index, modules) in expected.into_iter().enumerate() {
        let read = hosts.host(index).server_policy();
        assert_eq!(read.revision, 7);
        assert_eq!(read.disabled_modules, modules);
        assert_eq!(
            read.disabled_features,
            ["cinnabar:freelook", "cinnabar:zoom"]
        );
        assert_eq!(read.reason.as_deref(), Some("Ranked"));
        assert!(
            hosts.host(index).is_active(),
            "modules are the mod's to stop"
        );
    }
    // Another connection's snapshot may reuse the revision.
    sent.disabled_modules.clear();
    hosts.apply_server_policy(&sent);
    assert!(hosts.host(0).server_policy().disabled_modules.is_empty());
}

/// A mod must not declare an ID that servers cannot send, nor be refused one that they can.
#[test]
fn declared_mod_ids_and_policy_ids_share_one_grammar() {
    let mut ids: Vec<String> = (0..=0xff_u8).map(|byte| char::from(byte).into()).collect();
    ids.extend([0, 1].map(|extra| "a".repeat(mod_api::MAX_MOD_ID_BYTES + extra)));
    ids.push(String::new());
    for id in ids {
        assert_eq!(
            mod_api::is_mod_id(&id),
            protocol::is_server_policy_id(&id),
            "{id:?}"
        );
    }
}

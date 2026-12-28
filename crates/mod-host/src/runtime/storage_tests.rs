use super::*;
use crate::{ModGrants, settings_companion};
use std::fs;

/// Start with an isolated guest and no outstanding request.
fn state(settings: bool) -> State {
    State::new(
        ModGrants {
            settings,
            ..Default::default()
        },
        String::new(),
        Default::default(),
    )
}

/// Shutdown joins the actual worker and must flush even a just-submitted request.
fn finish(state: &mut State, component: &Path) -> Result<Completion, String> {
    state.storage.commit();
    let writer = SettingsWriter::new(component).unwrap();
    writer.submit_storage(std::mem::take(&mut state.storage.committed));
    drop(writer);
    state.storage.begin();
    state.poll(state.storage.last_id).unwrap()
}

#[test]
fn storage_denials_and_polls_all_charge_the_budget() {
    let mut guest = state(false);
    assert!(guest.write("a".into(), vec![]).unwrap().is_err());
    assert!(guest.read("a".into()).unwrap().is_err());
    assert!(guest.remove("a".into()).unwrap().is_err());
    assert!(guest.list().unwrap().is_err());
    for _ in 4..MAX_STORAGE_CALLS {
        assert!(guest.poll(0).unwrap().is_err());
    }
    assert!(guest.poll(0).is_err());
}

#[test]
fn storage_names_sizes_and_outstanding_requests() {
    let mut guest = state(true);
    for name in [
        "",
        ".",
        "..",
        ".a",
        "con",
        "LPT1.txt",
        "a/b",
        "a\\b",
        "nul.",
        "a:",
        "Ä",
        &"a".repeat(MAX_DOCUMENT_NAME_BYTES + 1),
    ] {
        guest.storage.begin();
        assert!(guest.read(name.to_owned()).unwrap().is_err(), "{name}");
    }
    assert!(
        guest
            .write("x".into(), vec![0; MAX_DOCUMENT_BYTES + 1])
            .unwrap()
            .is_err()
    );
    let id = guest
        .write(
            "a".repeat(MAX_DOCUMENT_NAME_BYTES),
            vec![0; MAX_DOCUMENT_BYTES],
        )
        .unwrap()
        .unwrap();
    for _ in 1..MAX_STORAGE_REQUESTS {
        guest.list().unwrap().unwrap();
    }
    assert!(guest.list().unwrap().is_err());
    assert_eq!(guest.poll(id).unwrap().unwrap(), Completion::Pending);
    guest.storage.commit();
    guest.storage.begin();
    assert!(guest.list().unwrap().is_err());
    assert!(guest.poll(0).unwrap().is_err());
}

#[test]
fn storage_only_commits_successful_callbacks_and_isolates_components() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("a.wasm");
    let mut guest = state(true);
    let mut failed = guest.frame_transaction();
    failed.write("lost".into(), vec![3]).unwrap().unwrap();
    drop(failed);
    assert!(guest.poll(0).unwrap().is_err());
    let mut frame = guest.frame_transaction();
    let id = frame.write("Data".into(), vec![0, 255]).unwrap().unwrap();
    guest.accept_frame(frame, true, true, 0);
    assert_eq!(finish(&mut guest, &path).unwrap(), Completion::Done);
    guest.storage.begin();
    assert_eq!(guest.poll(id).unwrap().unwrap(), Completion::Done);
    guest.read("DATA".into()).unwrap().unwrap();
    assert_eq!(
        finish(&mut guest, &path).unwrap(),
        Completion::Data(vec![0, 255])
    );
    guest.write("data".into(), vec![]).unwrap().unwrap();
    assert_eq!(finish(&mut guest, &path).unwrap(), Completion::Done);
    guest.list().unwrap().unwrap();
    assert_eq!(
        finish(&mut guest, &path).unwrap(),
        Completion::Names(vec!["data".into()])
    );
    let mut other = state(true);
    other.read("data".into()).unwrap().unwrap();
    assert_eq!(
        finish(&mut other, &dir.path().join("b.wasm")).unwrap(),
        Completion::Missing
    );
    guest.remove("data".into()).unwrap().unwrap();
    assert_eq!(finish(&mut guest, &path).unwrap(), Completion::Done);
    guest.read("data".into()).unwrap().unwrap();
    assert_eq!(finish(&mut guest, &path).unwrap(), Completion::Missing);
    assert!(!settings_companion(&path).exists());
}

#[test]
fn storage_rejects_corruption_and_over_quota_updates_without_replacement() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("a.wasm");
    let file = companion(&settings_companion(&path));
    let mut guest = state(true);
    for (count, size) in [
        (MAX_DOCUMENTS, 0),
        (MAX_STORAGE_BYTES / MAX_DOCUMENT_BYTES, MAX_DOCUMENT_BYTES),
    ] {
        let mut bytes = STORAGE_MAGIC.to_vec();
        for i in 0..count {
            let name = i.to_string();
            bytes.push(name.len() as u8);
            bytes.extend_from_slice(name.as_bytes());
            bytes.extend_from_slice(&(size as u32).to_le_bytes());
            bytes.resize(bytes.len() + size, 0);
        }
        fs::write(&file, &bytes).unwrap();
        let rejected = guest.write("extra".into(), vec![1]).unwrap().unwrap();
        guest.read("extra".into()).unwrap().unwrap();
        assert_eq!(finish(&mut guest, &path).unwrap(), Completion::Missing);
        assert_eq!(guest.poll(rejected).unwrap().unwrap_err(), "storage limit");
        assert_eq!(fs::metadata(&file).unwrap().len(), bytes.len() as u64);
        guest.write("0".into(), vec![]).unwrap().unwrap();
        assert_eq!(finish(&mut guest, &path).unwrap(), Completion::Done);
    }
    fs::write(&file, b"broken").unwrap();
    guest.remove("0".into()).unwrap().unwrap();
    assert!(finish(&mut guest, &path).is_err());
    assert_eq!(fs::read(file).unwrap(), b"broken");
}

#[cfg(unix)]
#[test]
fn storage_refuses_linked_companions() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("a.wasm");
    let target = dir.path().join("other");
    fs::write(&target, STORAGE_MAGIC).unwrap();
    std::os::unix::fs::symlink(&target, companion(&settings_companion(&path))).unwrap();
    let mut guest = state(true);
    guest.list().unwrap().unwrap();
    assert!(finish(&mut guest, &path).is_err());
    guest.write("a".into(), vec![0]).unwrap().unwrap();
    assert!(finish(&mut guest, &path).is_err());
    let file = companion(&settings_companion(&path));
    fs::remove_file(&file).unwrap();
    fs::hard_link(&target, file).unwrap();
    guest.list().unwrap().unwrap();
    assert!(finish(&mut guest, &path).is_err());
    assert_eq!(fs::read(target).unwrap(), STORAGE_MAGIC);
}

#[test]
fn storage_world_change_keeps_jobs_and_quarantine_drops_replies() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("guest.wat");
    fs::write(&path, crate::tests::fixture("", "Hello")).unwrap();
    let mut host = crate::ModHost::load_with_grants(
        &path,
        ModGrants {
            settings: true,
            ..Default::default()
        },
    )
    .unwrap();
    let guest = host.instance.store.data_mut();
    let id = guest.list().unwrap().unwrap();
    guest.storage.commit();
    host.instance.clear_drawing_world();
    let guest = host.instance.store.data_mut();
    assert_eq!(guest.poll(id).unwrap().unwrap(), Completion::Pending);
    Job::run(
        std::mem::take(&mut guest.storage.committed),
        &settings_companion(&path),
    );
    assert_eq!(guest.poll(id).unwrap().unwrap(), Completion::Names(vec![]));
    guest.storage.begin();
    host.instance.quarantine();
    assert!(host.instance.store.data_mut().poll(id).unwrap().is_err());
}

#[test]
fn storage_guest_write_survives_exit_only_after_success() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("guest.wat");
    let file = companion(&settings_companion(&path));
    for trap in [true, false] {
        let frame = format!(
            "i32.const 0 i32.const 3 i32.const 0 i32.const 3 i32.const 512 call $write {}",
            if trap { "unreachable" } else { "" }
        );
        let guest = crate::tests::fixture(&frame, "Doc")
            .replace("/hud@", "/storage@")
            .replacen("(result (error string))", "(result u32 (error string))", 1)
            .replace("set-label", "write")
            .replace(
                "(param \"text\" string)",
                "(param \"name\" string) (param \"data\" (list u8))",
            )
            .replace(
                "(func $label (param i32 i32 i32))",
                "(func $write (param i32 i32 i32 i32 i32))",
            )
            .replace("i32.const 0 i32.const 3 i32.const 512 call $label", "");
        fs::write(&path, guest).unwrap();
        let mut host = crate::ModHost::load_with_grants(
            &path,
            ModGrants {
                settings: true,
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(host.frame(false).is_err(), trap);
        drop(host);
        assert_eq!(file.exists(), !trap);
    }
    assert_eq!(decode(&fs::read(file).unwrap()).unwrap()["doc"], b"Doc");
}

#[test]
fn storage_batches_preserve_order_and_polling_rolls_back() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("guest.wasm");
    let mut guest = state(true);
    let first = guest.write("a".into(), vec![1]).unwrap().unwrap();
    guest.storage.commit();
    guest.storage.begin();
    let read = guest.read("a".into()).unwrap().unwrap();
    let second = guest.write("a".into(), vec![2]).unwrap().unwrap();
    let last = guest.read("a".into()).unwrap().unwrap();
    assert_eq!(
        finish(&mut guest, &path).unwrap(),
        Completion::Data(vec![2])
    );
    assert!(guest.poll(last).unwrap().is_err());
    guest.storage.commit();
    let mut failed = guest.frame_transaction();
    assert_eq!(
        failed.poll(read).unwrap().unwrap(),
        Completion::Data(vec![1])
    );
    failed.remove("a".into()).unwrap().unwrap();
    drop(failed);
    assert_eq!(
        guest.poll(read).unwrap().unwrap(),
        Completion::Data(vec![1])
    );
    assert_eq!(guest.poll(second).unwrap().unwrap(), Completion::Done);
    assert_eq!(guest.poll(first).unwrap().unwrap(), Completion::Done);
    assert!(guest.poll(last).unwrap().is_err());
    guest.read("a".into()).unwrap().unwrap();
    assert_eq!(
        finish(&mut guest, &path).unwrap(),
        Completion::Data(vec![2])
    );
}

#[cfg(unix)]
#[test]
fn storage_identical_writes_keep_the_existing_file() {
    use std::os::unix::fs::MetadataExt;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("guest.wasm");
    let file = companion(&settings_companion(&path));
    let mut guest = state(true);
    guest.write("a".into(), vec![1]).unwrap().unwrap();
    finish(&mut guest, &path).unwrap();
    let original = fs::File::open(&file).unwrap();
    guest.write("A".into(), vec![1]).unwrap().unwrap();
    assert_eq!(finish(&mut guest, &path).unwrap(), Completion::Done);
    assert_eq!(
        fs::metadata(file).unwrap().ino(),
        original.metadata().unwrap().ino()
    );
}

use std::{
    hint::black_box,
    io::{Cursor, Write},
    path::Path,
};

use criterion::{BatchSize, Criterion, criterion_group, criterion_main};
use protocol::{
    ResourcePackArchive, ResourcePackHandoff,
    session_wire::{
        CachedArchive, HandoffPack, HandoffPackReceiver, PackContentKey, SessionHandoff,
    },
};
use sha2::{Digest, Sha256};
use zip::{ZipWriter, write::SimpleFileOptions};

/// Files per pack, from a large texture pack down to a small sound or text pack.
const STACK: [usize; 4] = [1024, 256, 64, 8];
const FILE_BYTES: usize = 24 * 1024;

/// A pack of artwork-sized files that deflate no further, as PNG and OGG content does.
fn pack(id: &str, files: usize) -> Vec<u8> {
    let manifest = format!(
        r#"{{"format_version":2,"header":{{"uuid":"{id}","version":[1,0,0]}},"modules":[{{"type":"resources"}}]}}"#
    );
    let mut zip = ZipWriter::new(Cursor::new(Vec::new()));
    let options = SimpleFileOptions::default();
    zip.start_file("manifest.json", options).unwrap();
    zip.write_all(manifest.as_bytes()).unwrap();
    let mut state = files as u32 + 1;
    for index in 0..files {
        let body: Vec<u8> = (0..FILE_BYTES)
            .map(|_| {
                state ^= state << 13;
                state ^= state >> 17;
                state ^= state << 5;
                state as u8
            })
            .collect();
        zip.start_file(format!("textures/blocks/tile_{index}.png"), options)
            .unwrap();
        zip.write_all(&body).unwrap();
    }
    zip.finish().unwrap().into_inner()
}

/// The handoff of a rejoin, whose packs are all in the cache under `root`.
fn cached_handoff(root: &Path) -> SessionHandoff {
    let packs = STACK.iter().enumerate().map(|(index, &files)| {
        let uuid = format!("00000000-0000-0000-0000-{:012x}", index + 1);
        let bytes = pack(&uuid, files);
        let path = root.join(format!("{uuid}.mcpack"));
        std::fs::write(&path, &bytes).unwrap();
        HandoffPack {
            sha256: None,
            uuid,
            version: "1.0.0".into(),
            sub_pack: String::new(),
            content_key: PackContentKey::new(Vec::new()),
            size: bytes.len() as u64,
            cache: Some(CachedArchive {
                path,
                sha256: Sha256::digest(&bytes).into(),
            }),
        }
    });
    SessionHandoff {
        packs: packs.collect(),
        ..SessionHandoff::default()
    }
}

/// Reads and verifies the cached packs.
fn receive(handoff: &SessionHandoff, root: &Path) -> ResourcePackHandoff {
    let received = HandoffPackReceiver::new(handoff, Some(root))
        .and_then(HandoffPackReceiver::into_archives)
        .unwrap();
    let archives = handoff.packs.iter().zip(received).map(|(pack, archive)| {
        ResourcePackArchive::unencrypted(
            pack.uuid.parse().unwrap(),
            pack.version.clone(),
            pack.sub_pack.clone(),
            archive,
        )
    });
    ResourcePackHandoff::from_archives(archives.collect())
}

fn pack_join(criterion: &mut Criterion) {
    let root = Path::new(env!("CARGO_TARGET_TMPDIR")).join("pack_join");
    std::fs::create_dir_all(&root).unwrap();
    let root = root.canonicalize().unwrap();
    let handoff = cached_handoff(&root);
    let mut group = criterion.benchmark_group("pack_join");
    group.sample_size(20);
    group.bench_function("cached_stack", |bencher| {
        bencher.iter_with_large_drop(|| resource_pack::validate_handoff(receive(&handoff, &root)));
    });
    group.bench_function("admission", |bencher| {
        bencher.iter_batched(
            || receive(&handoff, &root),
            |packs| black_box(resource_pack::validate_handoff(packs)),
            BatchSize::PerIteration,
        );
    });
    group.finish();
}

criterion_group!(benches, pack_join);
criterion_main!(benches);

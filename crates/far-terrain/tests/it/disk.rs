use far_terrain::{
    ColumnPos, ColumnSummary, DiskBounds, DiskCache, DiskEvent, NamespaceKey, RegionPos, ServerKey,
    Versioned, decode_region, encode_region, region_index,
};

use crate::summary::{hilly, raised};

fn namespace(destination: &str) -> NamespaceKey {
    NamespaceKey {
        server: ServerKey::from_destination(destination),
        dimension: 0,
        level: 7,
        epoch: 0,
    }
}

#[test]
fn region_slots_cover_negative_columns() {
    let pos = ColumnPos::new(-1, -33);
    let region = RegionPos::of(pos);
    assert_eq!(region, RegionPos { x: -1, z: -2 });
    assert_eq!(region.column(region_index(pos)), pos);
    assert_eq!(RegionPos::parse(&region.file_name()), Some(region));
}

#[test]
fn region_codec_round_trips_and_rejects_damage() {
    let summary = Versioned {
        version: 1,
        summary: hilly().encode(),
    };
    let bytes = encode_region(&[(3, summary.clone()), (1000, summary.clone())]);
    assert_eq!(
        decode_region(&bytes).unwrap(),
        vec![(3, summary.clone()), (1000, summary)]
    );
    assert!(decode_region(&bytes[..bytes.len() - 1]).is_err());
    let mut extended = bytes.clone();
    extended.push(0);
    assert!(decode_region(&extended).is_err());
}

#[test]
fn server_identity_is_hashed_and_stable() {
    let key = ServerKey::from_destination("remote:play.example.net:19132");
    let text = key.to_string();
    assert_eq!(text.len(), 32);
    assert!(!text.contains("example"));
    assert_eq!(ServerKey::from_hex(&text), Some(key));
    assert_eq!(
        key,
        ServerKey::from_destination(" REMOTE:play.example.net:19132 ")
    );
    assert_ne!(
        key,
        ServerKey::from_destination("remote:play.example.net:19133")
    );
}

/// Directories of the format that kept one namespace per pack name no namespace now.
#[test]
fn namespace_directories_round_trip_and_reject_other_layouts() {
    let key = namespace("remote:a:1");
    assert_eq!(key.directory(), "0.0000000000000007.0");
    assert_eq!(NamespaceKey::parse(key.server, &key.directory()), Some(key));
    assert_eq!(key.world().namespace(key.epoch), key);
    for suffix in ["", "0", &"ab".repeat(32)] {
        let directory = format!("{}.{suffix}", key.directory());
        assert!(NamespaceKey::parse(key.server, &directory).is_none());
    }
}

/// Appends the integrity trailer every region format ends with.
fn sealed(mut bytes: Vec<u8>) -> Vec<u8> {
    let checksum = xxhash_rust::xxh64::xxh64(&bytes, 0);
    bytes.extend_from_slice(&checksum.to_le_bytes());
    bytes
}

/// A well-formed format 1 region holding one column.
fn format_1_region() -> Vec<u8> {
    let column = [1_u8, 0x63, 0, 0];
    let mut bytes = b"CNBRLOD3".to_vec();
    bytes.extend_from_slice(&1_u16.to_le_bytes());
    bytes.extend_from_slice(&0_u16.to_le_bytes());
    bytes.extend_from_slice(&(column.len() as u32).to_le_bytes());
    bytes.extend_from_slice(&7_u64.to_le_bytes());
    bytes.extend_from_slice(&1_u64.to_le_bytes());
    bytes.extend_from_slice(&column);
    sealed(bytes)
}

/// Format 1 files read as missing, are deleted wherever they lie, and never block a write.
#[test]
fn format_1_regions_are_discarded() {
    assert!(decode_region(&format_1_region()).is_err());
    let root = tempfile::tempdir().unwrap();
    let bounds = DiskBounds {
        server_cap_bytes: u64::MAX,
        global_cap_bytes: u64::MAX,
    };
    let ns = namespace("remote:a:1");
    let server = root.path().join(ns.server.to_string());
    let current = server.join(ns.directory());
    let per_pack = server.join(format!("{}.{}", ns.directory(), "ab".repeat(32)));
    let regions = [0, 1, 2].map(|x| RegionPos { x, z: 0 });
    for directory in [&current, &per_pack] {
        std::fs::create_dir_all(directory).unwrap();
        for region in regions {
            std::fs::write(directory.join(region.file_name()), format_1_region()).unwrap();
        }
    }
    let disk = DiskCache::spawn(root.path().to_owned(), bounds).unwrap();
    disk.load(ns, regions[0]);
    assert!(loaded(&disk).is_empty());
    assert!(!current.join(regions[0].file_name()).exists());

    let summary = Versioned {
        version: 1,
        summary: hilly().encode(),
    };
    disk.write(ns, regions[1], vec![(0, summary.clone())]);
    disk.load(ns, regions[1]);
    assert_eq!(
        loaded(&disk),
        [(ColumnPos::new(32, 0), summary.summary.hash)]
    );
    assert!(!current.join(regions[2].file_name()).exists());
    assert!(!per_pack.exists());
}

/// Truncated files fail whole, and damage behind a valid checksum never panics.
#[test]
fn damaged_regions_are_rejected() {
    let column = |version: u64| Versioned {
        version,
        summary: raised(&hilly(), version as i16).encode(),
    };
    let bytes = encode_region(&[(3, column(1)), (900, column(2))]);
    for length in 0..bytes.len() {
        assert!(decode_region(&bytes[..length]).is_err(), "{length} bytes");
    }
    let content = &bytes[..bytes.len() - 8];
    for index in 0..content.len() {
        let mut damaged = content.to_vec();
        damaged[index] ^= 0xff;
        for (_, column) in decode_region(&sealed(damaged)).unwrap_or_default() {
            let _ = ColumnSummary::decode(&column.summary.bytes);
        }
        assert!(decode_region(&sealed(content[..index].to_vec())).is_err());
    }
}

/// Rolling ground with lakes, trees over the grass and a cave mouth.
fn terrain(pos: ColumnPos) -> ColumnSummary {
    use far_terrain::{ColumnSpan, MaterialId, SpanKind, SpanLight};
    let material = |id: u32| MaterialId::from_network_hash(id.wrapping_mul(0x9e37_79b9));
    ColumnSummary::from_fn(|x, z| {
        let (x, z) = (pos.x * 16 + x as i32, pos.z * 16 + z as i32);
        let height = 66.0
            + 9.0 * (x as f32 / 37.0).sin() * (z as f32 / 53.0).cos()
            + 3.0 * (x as f32 / 11.0 + z as f32 / 17.0).sin();
        let top = height as i16;
        let span = |min_y, max_y, block| ColumnSpan {
            min_y,
            max_y,
            material: material(block),
            biome: (x.div_euclid(100) & 3) as u16,
            light: SpanLight::new(15, 0),
            kind: SpanKind::Solid,
        };
        let mut spans = Vec::new();
        if top < 62 {
            spans.push(ColumnSpan {
                kind: SpanKind::Water,
                ..span(top + 1, 62, 1)
            });
            spans.push(span(16, top, 2));
        } else {
            let (tree_x, tree_z) = (x.rem_euclid(13) - 5, z.rem_euclid(11) - 5);
            if tree_x * tree_x + tree_z * tree_z < 6 {
                spans.push(span(top + 4, top + 6, 3));
            }
            if (x.rem_euclid(90)) < 12 && z.rem_euclid(70) < 9 {
                spans.push(span(top - 5, top, 4));
                spans.push(span(16, top - 10, 5));
            } else {
                spans.push(span(16, top, if (x ^ z) % 7 == 0 { 6 } else { 4 }));
            }
        }
        spans
    })
}

/// A region round-trips and stays within the average the disk cap is planned for.
#[test]
fn a_region_of_terrain_stays_within_its_disk_budget() {
    let region = RegionPos { x: -1, z: 2 };
    let columns: Vec<_> = (0..1024)
        .map(|index| {
            let summary = terrain(region.column(index)).encode();
            (
                index,
                Versioned {
                    version: 1,
                    summary,
                },
            )
        })
        .collect();
    let bytes = encode_region(&columns);
    assert_eq!(bytes, encode_region(&columns));
    assert_eq!(decode_region(&bytes).unwrap(), columns);
    let average = bytes.len() as u64 / 1024;
    assert!(
        average <= far_terrain::config::AVERAGE_SUMMARY_BYTES,
        "{average} bytes a column"
    );
}

fn loaded(disk: &DiskCache) -> Vec<(ColumnPos, u64)> {
    disk.sync();
    disk.events()
        .flat_map(|event| match event {
            DiskEvent::Loaded { columns, .. } => columns,
            DiskEvent::Resolved { .. } | DiskEvent::Written { .. } => Vec::new(),
        })
        .map(|(pos, column)| (pos, column.summary.hash))
        .collect()
}

#[test]
fn written_regions_load_back_and_later_writes_merge() {
    let root = tempfile::tempdir().unwrap();
    let bounds = DiskBounds {
        server_cap_bytes: u64::MAX,
        global_cap_bytes: u64::MAX,
    };
    let disk = DiskCache::spawn(root.path().to_owned(), bounds).unwrap();
    let ns = namespace("remote:a:1");
    let summary = Versioned {
        version: 1,
        summary: hilly().encode(),
    };
    let region = RegionPos { x: 0, z: 0 };
    disk.write(ns, region, vec![(0, summary.clone())]);
    disk.write(ns, region, vec![(33, summary.clone())]);
    disk.load(ns, region);
    assert_eq!(
        loaded(&disk),
        vec![
            (ColumnPos::new(0, 0), summary.summary.hash),
            (ColumnPos::new(1, 1), summary.summary.hash)
        ]
    );
    let names: Vec<String> = std::fs::read_dir(root.path())
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .collect();
    assert!(names.contains(&ns.server.to_string()), "no address on disk");
}

/// Only one cache worker may merge and replace files under a shared root.
#[test]
fn a_shared_root_has_one_writer_until_shutdown() {
    let root = tempfile::tempdir().unwrap();
    let bounds = DiskBounds {
        server_cap_bytes: u64::MAX,
        global_cap_bytes: u64::MAX,
    };
    let disk = DiskCache::spawn(root.path().into(), bounds).unwrap();
    assert!(DiskCache::spawn(root.path().into(), bounds).is_none());
    drop(disk);
    assert!(DiskCache::spawn(root.path().into(), bounds).is_some());
}

/// Damage to a version header, including an exhausted counter, is a cache miss.
#[test]
fn region_versions_are_integrity_checked() {
    let column = Versioned {
        version: 100,
        summary: hilly().encode(),
    };
    let encoded = encode_region(&[(0, column)]);
    for version in [101, u64::MAX - 1, u64::MAX] {
        let mut damaged = encoded.clone();
        damaged[24..32].copy_from_slice(&version.to_le_bytes());
        assert!(decode_region(&damaged).is_err());
    }
    for version in [u64::MAX - 1, u64::MAX] {
        assert!(
            decode_region(&encode_region(&[(
                0,
                Versioned {
                    version,
                    summary: hilly().encode()
                }
            )]))
            .is_err()
        );
    }
}

#[test]
fn caps_evict_least_recently_used_regions() {
    let root = tempfile::tempdir().unwrap();
    let summary = Versioned {
        version: 1,
        summary: hilly().encode(),
    };
    let region_bytes = encode_region(&[(0, summary.clone())]).len() as u64;
    let bounds = DiskBounds {
        server_cap_bytes: region_bytes * 2,
        global_cap_bytes: region_bytes * 3,
    };
    let disk = DiskCache::spawn(root.path().to_owned(), bounds).unwrap();
    let (a, b) = (namespace("remote:a:1"), namespace("remote:b:1"));
    let regions = [0, 1, 2].map(|x| RegionPos { x, z: 0 });
    disk.write(a, regions[0], vec![(0, summary.clone())]);
    disk.write(a, regions[1], vec![(0, summary.clone())]);
    disk.load(a, regions[0]);
    disk.write(a, regions[2], vec![(0, summary.clone())]);
    for region in regions {
        disk.load(a, region);
    }
    let survivors: Vec<i32> = loaded(&disk).iter().map(|(pos, _)| pos.x).collect();
    assert_eq!(
        survivors,
        vec![0, 0, 64],
        "region 1 was least recently used"
    );

    disk.write(b, regions[0], vec![(0, summary.clone())]);
    disk.write(b, regions[1], vec![(0, summary.clone())]);
    for region in regions {
        disk.load(a, region);
    }
    assert_eq!(
        loaded(&disk).len(),
        1,
        "the global cap evicted the oldest of server a"
    );
}

/// Of two writes to one slot, the higher version stays whatever order they land in.
#[test]
fn region_writes_keep_the_higher_version() {
    let root = tempfile::tempdir().unwrap();
    let bounds = DiskBounds {
        server_cap_bytes: u64::MAX,
        global_cap_bytes: u64::MAX,
    };
    let disk = DiskCache::spawn(root.path().to_owned(), bounds).unwrap();
    let ns = namespace("remote:a:1");
    let region = RegionPos { x: 0, z: 0 };
    let newer = Versioned {
        version: 9,
        summary: hilly().encode(),
    };
    let older = Versioned {
        version: 4,
        summary: raised(&hilly(), 3).encode(),
    };
    disk.write(ns, region, vec![(0, newer.clone())]);
    disk.write(ns, region, vec![(0, older)]);
    disk.load(ns, region);
    assert_eq!(
        loaded(&disk),
        vec![(ColumnPos::new(0, 0), newer.summary.hash)]
    );
}

/// Two worlds resolved before either writes get different epochs.
#[test]
fn resolutions_reserve_their_epochs() {
    let root = tempfile::tempdir().unwrap();
    let bounds = DiskBounds {
        server_cap_bytes: u64::MAX,
        global_cap_bytes: u64::MAX,
    };
    let disk = DiskCache::spawn(root.path().to_owned(), bounds).unwrap();
    let world = namespace("remote:a:1").world();
    let hilly_probe = raised(&hilly(), 9);
    disk.resolve(
        world,
        1,
        far_terrain::ResolutionIntent::Probed,
        vec![(ColumnPos::new(0, 0), hilly())],
    );
    disk.resolve(
        world,
        2,
        far_terrain::ResolutionIntent::Probed,
        vec![(ColumnPos::new(0, 0), hilly_probe)],
    );
    disk.sync();
    let epochs: Vec<u32> = disk
        .events()
        .filter_map(|event| match event {
            DiskEvent::Resolved { epoch, .. } => Some(epoch),
            _ => None,
        })
        .collect();
    assert_eq!(epochs.len(), 2);
    assert_ne!(epochs[0], epochs[1]);
}

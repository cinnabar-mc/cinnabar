use super::*;

/// Encodes a fixed little-endian root with damage and an empty enchantment list.
fn source(damage: i32) -> Arc<[u8]> {
    let mut bytes = vec![255, 255, 1, 10, 0, 0, 3, 6, 0];
    bytes.extend_from_slice(b"Damage");
    bytes.extend_from_slice(&damage.to_le_bytes());
    bytes.extend_from_slice(&[9, 4, 0]);
    bytes.extend_from_slice(b"ench");
    bytes.extend_from_slice(&[10, 0, 0, 0, 0, 0]);
    bytes.into()
}

#[test]
fn unchanged_source_shares_facts_and_changed_source_refreshes_damage() {
    let cache = ItemStackFactsCache::default();
    let first = source(7);
    let facts = cache.get(&first, false);
    assert_eq!(facts.damage, Some(7));
    assert!(facts.has_enchantment_list);
    assert!(facts.display.enchantments.is_empty());
    assert!(Arc::ptr_eq(&facts, &cache.get(&Arc::clone(&first), false)));
    assert!(Arc::ptr_eq(&facts, &cache.clone().get(&first, false)));
    let changed = source(9);
    assert_eq!(cache.get(&changed, false).damage, Some(9));
    assert_eq!(facts.damage, Some(7));
    assert!(!Arc::ptr_eq(&facts, &cache.get(&changed, false)));
}

#[test]
fn damage_integer_tags_publish_their_signed_item_value() {
    for (raw, signed, shown) in [
        (32_767, 32_767, Some(32_767)),
        (32_768, -32_768, None),
        (65_535, -1, None),
        (65_536, 0, Some(0)),
        (-32_769, 32_767, Some(32_767)),
        (i32::MAX, -1, None),
        (i32::MIN, 0, Some(0)),
    ] {
        let extra = source(raw);
        assert_eq!(crate::item_extra_damage_integer(&extra), Some(raw));
        assert_eq!(crate::item_extra_damage_value(&extra), Some(signed));
        assert_eq!(crate::item_extra_damage(&extra), shown);
        assert_eq!(
            ItemStackFactsCache::default().get(&extra, false).damage,
            shown
        );
    }
}

#[test]
fn tail_is_borrowed_and_projectile_work_is_limited_to_crossbows() {
    let source = source(7);
    assert_eq!(
        super::super::decode_extra_nbt(&source).unwrap().as_ptr(),
        source[3..].as_ptr()
    );
    let mut bytes = vec![255, 255, 1, 10, 0, 0, 10, 11, 0];
    bytes.extend_from_slice(b"chargedItem");
    bytes.extend_from_slice(&[8, 4, 0]);
    bytes.extend_from_slice(b"Name");
    let name = b"minecraft:arrow";
    bytes.extend_from_slice(&(name.len() as u16).to_le_bytes());
    bytes.extend_from_slice(name);
    bytes.extend_from_slice(&[0, 0]);
    let extra = Arc::from(bytes);
    let cache = ItemStackFactsCache::default();
    let ordinary = cache.get(&extra, false);
    assert!(ordinary.charged_projectile().is_none());
    let charged = cache.get(&extra, true);
    assert!(Arc::ptr_eq(&ordinary, &charged));
    assert_eq!(
        charged.charged_projectile().as_deref(),
        Some("minecraft:arrow")
    );
    let ((ordinary_again, charged_again), allocations) =
        test_alloc::count(|| (cache.get(&extra, false), cache.get(&extra, true)));
    assert!(Arc::ptr_eq(&ordinary_again, &charged_again));
    assert!(Arc::ptr_eq(&ordinary, &ordinary_again));
    assert_eq!(allocations, 0);
}

#[test]
fn cache_bounds_entries_and_retained_bytes_without_changing_returned_facts() {
    let cache = ItemStackFactsCache::default();
    let first = source(7);
    let retained = cache.get(&first, false);
    for damage in 0..MAX_FACT_ENTRIES as i32 + 1 {
        assert_eq!(
            cache.get(&source(damage), false).damage,
            Some(damage as u32)
        );
    }
    assert_eq!(retained.damage, Some(7));
    let state = cache.0.lock().unwrap();
    assert!(state.entries.len() <= MAX_FACT_ENTRIES);
    assert!(state.bytes <= MAX_FACT_BYTES);
}

#[test]
fn warmed_presentation_facts_do_not_allocate() {
    let mut bytes = vec![255, 255, 1, 10, 0, 0, 10, 7, 0];
    bytes.extend_from_slice(b"display");
    bytes.extend_from_slice(&[8, 4, 0]);
    bytes.extend_from_slice(b"Name");
    bytes.extend_from_slice(&[6, 0]);
    bytes.extend_from_slice(b"A tool");
    bytes.extend_from_slice(&[0, 0]);
    let source = Arc::from(bytes);
    let cache = ItemStackFactsCache::default();
    let facts = cache.get(&source, false);
    assert_eq!(facts.display.name.as_deref(), Some("A tool"));
    let (uncached, fresh_allocations) = test_alloc::count(|| item_display(&source));
    let (shared, allocations) = test_alloc::count(|| cache.get(&source, false));
    assert_eq!(uncached.name, shared.display.name);
    assert!(Arc::ptr_eq(&facts, &shared));
    assert_eq!(allocations, 0);
    println!("named-stack display allocations: fresh={fresh_allocations}, cached={allocations}");
}

#[test]
fn headerless_sources_share_empty_facts_without_spending_cache_entries() {
    let cache = ItemStackFactsCache::default();
    let empty = cache.get(&Arc::from([]), false);
    let odd = cache.get(&Arc::from([1, 2, 3]), true);
    assert!(Arc::ptr_eq(&empty, &odd));
    assert!(empty.display.name.is_none());
    assert!(empty.charged_projectile().is_none());
    assert!(empty.damage.is_none());
    assert!(cache.0.lock().unwrap().entries.is_empty());
}

#[test]
fn contents_decode_once_for_each_retained_stack() {
    let mut bytes = vec![255, 255, 1, 10, 0, 0, 9, 5, 0];
    bytes.extend_from_slice(b"Items");
    bytes.push(10);
    bytes.extend_from_slice(&1_i32.to_le_bytes());
    bytes.extend_from_slice(&[1, 5, 0]);
    bytes.extend_from_slice(b"Count");
    bytes.extend_from_slice(&[3, 8, 4, 0]);
    bytes.extend_from_slice(b"Name");
    bytes.extend_from_slice(&[4, 0]);
    bytes.extend_from_slice(b"dirt");
    bytes.extend_from_slice(&[0, 0]);
    let source = Arc::from(bytes);
    let cache = ItemStackFactsCache::default();
    let facts = cache.get(&source, false);
    assert!(facts.contents.get().is_none());
    assert_eq!(facts.contents().listed.len(), 1);
    let (count, allocations) =
        test_alloc::count(|| cache.get(&source, false).contents().listed.len());
    assert_eq!((count, allocations), (1, 0));
}

/// A blank lore line costs two bytes on the wire. Decoding must not allocate for each, and the
/// cache must count what it keeps for them.
#[test]
fn many_short_lore_lines_decode_together_and_count_against_the_cache() {
    const LINES: usize = 50_000;
    let mut bytes = vec![255, 255, 1, 10, 0, 0, 10, 7, 0];
    bytes.extend_from_slice(b"display");
    bytes.extend_from_slice(&[9, 4, 0]);
    bytes.extend_from_slice(b"Lore");
    bytes.push(8);
    bytes.extend_from_slice(&(LINES as i32).to_le_bytes());
    bytes.resize(bytes.len() + LINES * 2 + 2, 0);
    let source: Arc<[u8]> = bytes.into();
    let (display, allocations) = test_alloc::count(|| item_display(&source));
    assert_eq!(display.lore.len(), LINES);
    assert!(allocations < 100, "{allocations} allocations");
    let cache = ItemStackFactsCache::default();
    cache.get(&source, false);
    let kept = cache.0.lock().unwrap().bytes - source.len() * 2;
    assert!(kept >= LINES * size_of::<u32>(), "{kept} bytes counted");
}

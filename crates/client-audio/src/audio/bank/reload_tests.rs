use super::*;

#[test]
fn a_pack_switch_only_evicts_old_and_new_waveforms() {
    let bytes = assets::sound_bank::encode_sound_bank(b"{}", b"{}", b"{}", &[]).unwrap();
    let mut bank = SoundBank::from_index(SoundBankIndex::decode_prefix(&bytes).unwrap(), None);
    let pack = |path: &str| {
        let mut pack = ServerSoundPack::default();
        pack.files.insert(path.into());
        Some(Arc::new(pack))
    };
    bank.install_server(pack("sounds/old"));
    let pcm = Arc::new(Pcm {
        channels: 1,
        rate: 8000,
        samples: Arc::from([123, 456]),
    });
    for path in ["sounds/first", "SOUNDS/OLD", "sounds/new", "sounds/last"] {
        bank.insert_test_pcm(path, pcm.clone());
    }
    assert!(bank.pcm("sounds/missing", false).is_none());
    assert!(bank.failed.contains("sounds/missing"));
    bank.install_server(pack("sounds/new"));
    assert!(bank.failed.is_empty());
    assert_eq!(bank.cache_bytes, 2 * size_of_val(&*pcm.samples));
    assert!(
        bank.cache_order
            .iter()
            .map(Box::as_ref)
            .eq(["sounds/first", "sounds/last"])
    );
    for path in ["sounds/first", "sounds/last"] {
        let PcmLookup::Ready(kept) = bank.lookup(path, false) else {
            panic!("untouched vanilla PCM was evicted");
        };
        assert!(Arc::ptr_eq(&kept, &pcm));
    }
    assert!(!bank.cache.contains_key("SOUNDS/OLD"));
    assert!(!bank.cache.contains_key("sounds/new"));
}

#[tokio::test]
async fn decoded_bytes_stay_charged_until_the_result_is_dropped() {
    use std::task::{Context, Waker};

    let (results, mut done) = Completions::channel();
    let pcm = Pcm {
        channels: 1,
        rate: 8000,
        samples: Arc::from([1, 2]),
    };
    let size = size_of_val(&*pcm.samples);
    let held = Arc::clone(&results.bytes)
        .try_acquire_many_owned((MAX_COMPLETED_BYTES - size + 1) as u32)
        .unwrap();
    let mut send = std::pin::pin!(results.send(0, "sounds/test".into(), Some(pcm)));
    let mut context = Context::from_waker(Waker::noop());
    assert!(send.as_mut().poll(&mut context).is_pending());
    drop(held);
    assert!(send.await);
    assert_eq!(
        results.bytes.available_permits(),
        MAX_COMPLETED_BYTES - size
    );
    drop(done.try_recv().unwrap());
    assert_eq!(results.bytes.available_permits(), MAX_COMPLETED_BYTES);
}

#[tokio::test]
async fn replacing_a_pack_preserves_the_pool_and_discards_stale_completion() {
    let encoded = assets::sound_bank::encode_sound_bank(b"{}", b"{}", b"{}", &[]).unwrap();
    let mut bank = SoundBank::from_parts(
        SoundBankIndex::decode_prefix(&encoded).unwrap(),
        SoundEventTables::default(),
        None,
    );
    let (jobs, _job_queue) = sync_channel(MAX_QUEUED_DECODES);
    let (results, done) = Completions::channel();
    let generation = Arc::new(AtomicU64::new(0));
    bank.decoder = Some(Decoder {
        jobs,
        done,
        generation: Arc::clone(&generation),
        encoded_bytes: Arc::new(AtomicUsize::new(0)),
        server: Arc::new(Mutex::new((0, None))),
        external: false,
    });
    bank.install_server(Some(Arc::new(ServerSoundPack::default())));
    let decoder = bank.decoder.as_ref().expect("one pool survives reload");
    assert!(Arc::ptr_eq(&decoder.generation, &generation));
    let epoch = generation.load(Ordering::Acquire);
    assert_ne!(epoch, 0);
    bank.in_flight.insert("sounds/shared".into(), (false, 0));
    let pcm = |value| Pcm {
        channels: 1,
        rate: 8000,
        samples: vec![value; 2].into(),
    };
    assert!(
        results
            .send(0, "sounds/shared".into(), Some(pcm(1234)))
            .await
    );
    assert!(
        results
            .send(epoch, "sounds/shared".into(), Some(pcm(-2345)))
            .await
    );
    bank.poll();
    let PcmLookup::Ready(loaded) = bank.lookup("sounds/shared", false) else {
        panic!("current generation completed");
    };
    assert_eq!(loaded.samples.first(), Some(&-2345));
    assert!(!bank.is_decoding("sounds/shared"));
}

#[test]
fn queued_input_budget_remains_held_across_pack_generations() {
    let decoder = Decoder::spawn(0, None).unwrap();
    let held = decoder.reserve(MAX_QUEUED_DECODE_BYTES).unwrap();
    decoder.generation.store(1, Ordering::Release);
    assert!(decoder.reserve(1).is_none());
    drop(held);
    assert!(decoder.reserve(MAX_QUEUED_DECODE_BYTES).is_some());
}

#[test]
fn stale_queued_sounds_do_not_retain_previous_pack_archives() {
    let encoded = assets::sound_bank::encode_sound_bank(b"{}", b"{}", b"{}", &[]).unwrap();
    let mut bank = SoundBank::from_parts(
        SoundBankIndex::decode_prefix(&encoded).unwrap(),
        SoundEventTables::default(),
        None,
    );
    let (jobs, _job_queue) = sync_channel(MAX_QUEUED_DECODES);
    let (_results, done) = Completions::channel();
    bank.decoder = Some(Decoder {
        jobs,
        done,
        generation: Arc::new(AtomicU64::new(0)),
        encoded_bytes: Arc::new(AtomicUsize::new(0)),
        server: Arc::new(Mutex::new((0, None))),
        external: false,
    });
    let mut retired = Vec::new();
    for _ in 0..4 {
        let mut pack = ServerSoundPack::default();
        pack.files.insert("sounds/pending".into());
        let pack = Arc::new(pack);
        retired.push(Arc::downgrade(&pack));
        bank.install_server(Some(pack));
        assert!(matches!(
            bank.lookup("sounds/pending", false),
            PcmLookup::Pending
        ));
    }
    for pack in &retired[..retired.len() - 1] {
        assert!(
            pack.upgrade().is_none(),
            "queued jobs must not own retired archives"
        );
    }
    assert!(retired.last().unwrap().upgrade().is_some());
}

use super::super::jobs::ImageJob;
use super::*;

/// An original two-by-two source whose decoded pixels are known.
fn source() -> Source {
    let mut encoded = std::io::Cursor::new(Vec::new());
    image::RgbaImage::from_pixel(2, 2, image::Rgba([17, 29, 41, 255]))
        .write_to(&mut encoded, image::ImageFormat::Png)
        .unwrap();
    super::super::source(encoded.into_inner().into()).unwrap()
}

#[test]
fn reservation_covers_queued_work_and_unconsumed_pixels() {
    let mut jobs = FittedDecodes::default();
    let (sender, receiver) = crossbeam_channel::bounded(1);
    let source = source();
    assert!(!jobs.completion_waiting());
    jobs.request_to("first", &source, None, Some(&sender));
    assert!(!jobs.completion_waiting());
    receiver.try_recv().unwrap().run();
    assert!(jobs.completion_waiting());
    jobs.request_to("second", &source, None, Some(&sender));
    assert!(receiver.is_empty());
    assert_eq!(jobs.pending(), Some("first"));
    let (key, decoded) = jobs.collect().unwrap();
    assert_eq!(key, "first");
    assert_eq!(decoded, Some(Decoded::Texels([17, 29, 41, 255].repeat(4))));
    assert!(jobs.pending().is_none());
    assert!(!jobs.completion_waiting());
    jobs.request_to("second", &source, None, Some(&sender));
    assert_eq!(receiver.try_recv().unwrap().key, "second");
}

#[test]
fn a_full_queue_retains_only_one_input_and_cancellation_skips_decode() {
    let (sender, receiver) = crossbeam_channel::bounded(1);
    let source = source();
    let mut occupying = FittedDecodes::default();
    occupying.request_to("occupied", &source, None, Some(&sender));
    let mut jobs = FittedDecodes::default();
    jobs.request_to("retry", &source, None, Some(&sender));
    assert!(jobs.completion_waiting());
    assert!(jobs.retry.is_some());
    let references = Arc::strong_count(&source.bytes);
    for _ in 0..100 {
        jobs.request_to("deferred", &source, None, Some(&sender));
    }
    assert_eq!(Arc::strong_count(&source.bytes), references);
    assert_eq!(jobs.pending(), Some("retry"));
    let cancelled_retry = jobs.retry.take().unwrap();
    let completed = jobs.receiver.clone();
    drop(jobs);
    cancelled_retry.run_with(|_, _| panic!("cancelled job decoded"));
    assert!(completed.is_empty());
    let queued = receiver.try_recv().unwrap();
    let completed = occupying.receiver.clone();
    drop(occupying);
    queued.run_with(|_, _| panic!("retired atlas decoded queued input"));
    assert!(completed.is_empty());
}

#[test]
fn retirement_during_decode_discards_the_completion() {
    let mut jobs = FittedDecodes::default();
    let (sender, receiver) = crossbeam_channel::bounded(1);
    jobs.request_to("first", &source(), None, Some(&sender));
    let completed = jobs.receiver.clone();
    receiver.try_recv().unwrap().run_with(|_, _| {
        drop(jobs);
        Some(vec![255; 16])
    });
    assert!(completed.is_empty());
}

#[test]
fn unavailable_workers_report_failure_without_inline_decode() {
    let mut jobs = FittedDecodes::default();
    jobs.request_to("missing", &source(), None, None);
    assert_eq!(jobs.pending(), Some("missing"));
    assert_eq!(jobs.collect(), Some(("missing".into(), None)));
    assert!(jobs.pending().is_none());
}

/// A decode for a slot finishes the whole page away from the frame.
#[test]
fn slot_decodes_complete_as_padded_pages() {
    let mut jobs = FittedDecodes::default();
    let (sender, receiver) = crossbeam_channel::bounded(1);
    let slot = SlotImage {
        size: [2, 2],
        page_side: 4,
    };
    jobs.request_to("slot", &source(), Some(slot), Some(&sender));
    receiver.try_recv().unwrap().run();
    let (_, decoded) = jobs.collect().unwrap();
    let Some(Decoded::Page(page)) = decoded else {
        panic!("a slot decode must finish its page");
    };
    assert_eq!(page.dimensions(), [4, 4]);
    let texel = |x: usize, y: usize| &page.pixels()[(y * 4 + x) * 4..][..4];
    for y in 0..4 {
        for x in 0..4 {
            let inside = x < 3 && y < 3;
            let expected = if inside { [17, 29, 41, 255] } else { [0; 4] };
            assert_eq!(texel(x, y), expected, "texel {x},{y}");
        }
    }
}

use super::*;

/// A 28-byte vertex, as a packed layout stores.
const STRIDE: u64 = 28;
const FACE_BYTES: u64 = face_bytes(STRIDE);

fn plan(faces: u32) -> SectionPlan {
    SectionPlan {
        faces,
        categories: [0..faces, faces..faces, faces..faces],
        facing: Default::default(),
        jobs: Default::default(),
    }
}

fn entity(index: u32) -> Entity {
    Entity::from_raw_u32(index).unwrap()
}

/// Every section the next frame tries for room, in entity order.
fn requested(residency: &mut Residency) -> Vec<Entity> {
    let mut requested: Vec<_> = residency
        .take_requests(None, |_| Some([0; 3]))
        .into_iter()
        .map(|Reverse(request)| request.entity)
        .collect();
    requested.sort();
    requested
}

/// Frames without streaming, enough for draining to start.
fn settle(residency: &mut Residency) {
    for _ in 0..DRAIN_SETTLED_FRAMES {
        residency.observe_frame(false);
    }
}

#[test]
fn pages_hold_the_page_size_or_the_binding_limit() {
    let residency = Residency::new(u64::MAX / 2, 1 << 30, STRIDE);
    assert_eq!(u64::from(residency.page_faces), PAGE_BYTES / FACE_BYTES);
    let small = Residency::new(100 * FACE_BYTES, 1 << 30, STRIDE);
    assert_eq!(small.page_faces, 100);
}

#[test]
fn revoking_a_page_that_failed_to_allocate_drops_it_and_parks_the_section() {
    let mut residency = Residency::new(10 * FACE_BYTES, 1 << 30, STRIDE);
    let first = residency.place(entity(1), &plan(10)).unwrap();
    residency.commit(entity(1), &first, &plan(10), [0; 3]);
    let opened = residency.place(entity(2), &plan(5)).unwrap();
    assert!(opened.new_page);
    residency.revoke(entity(2), [0; 3], &opened);
    assert_eq!(residency.pages.len(), 1);
    assert_eq!(residency.capacity_faces(), 10);
    assert_eq!(residency.waiting_len(), 1);
    assert!(!residency.sections.contains_key(&entity(2)));
}

#[test]
fn pages_open_whole_and_the_last_takes_what_the_budget_leaves() {
    let mut residency = Residency::new(100 * FACE_BYTES, 250 * FACE_BYTES, STRIDE);
    let first = residency.place(entity(1), &plan(60)).unwrap();
    assert_eq!(
        first,
        Placement {
            page: 0,
            faces: 0..60,
            new_page: true
        }
    );
    assert_eq!(residency.capacity_faces(), 100, "a page opens at full size");
    residency.commit(entity(1), &first, &plan(60), [0; 3]);
    let second = residency.place(entity(2), &plan(40)).unwrap();
    assert_eq!(
        second,
        Placement {
            page: 0,
            faces: 60..100,
            new_page: false
        },
        "faces fill the open page before another opens"
    );
    residency.commit(entity(2), &second, &plan(40), [0; 3]);
    let third = residency.place(entity(3), &plan(90)).unwrap();
    assert_eq!((third.page, third.new_page), (1, true));
    residency.commit(entity(3), &third, &plan(90), [0; 3]);
    let fourth = residency.place(entity(4), &plan(50)).unwrap();
    assert_eq!((fourth.page, fourth.new_page), (2, true));
    assert_eq!(
        residency.pages[2].faces.capacity(),
        50,
        "the last page is what the budget leaves"
    );
    residency.commit(entity(4), &fourth, &plan(50), [0; 3]);
    assert_eq!(
        residency.place(entity(5), &plan(20)),
        None,
        "the budget is spent"
    );
    assert_eq!(residency.pages.len(), 3);
    residency.remove(entity(3));
    assert_eq!(
        residency
            .place(entity(5), &plan(20))
            .map(|placed| placed.page),
        Some(1),
        "removed faces are reused"
    );
}

#[test]
fn a_replacement_that_does_not_fit_keeps_the_old_faces() {
    let mut residency = Residency::new(100 * FACE_BYTES, 100 * FACE_BYTES, STRIDE);
    let placement = residency.place(entity(1), &plan(10)).unwrap();
    residency.commit(entity(1), &placement, &plan(10), [0; 3]);
    assert_eq!(residency.place(entity(1), &plan(101)), None);
    assert_eq!(residency.sections[&entity(1)].faces, 0..10);
    assert!(
        residency.place(entity(2), &plan(90)).is_some(),
        "only the old faces stay taken"
    );
}

#[test]
fn the_origin_follows_the_camera_on_a_grid_and_counts_epochs() {
    let mut residency = Residency::new(1 << 20, 1 << 20, STRIDE);
    assert!(residency.follow_camera(DVec3::new(700.0, 64.0, -1600.0)));
    assert_eq!(residency.origin, Some(IVec3::new(1024, 0, -2048)));
    assert!(!residency.follow_camera(DVec3::new(3000.0, 64.0, -2048.0)));
    assert!(residency.follow_camera(DVec3::new(6000.0, 64.0, -2048.0)));
    assert_eq!(residency.origin, Some(IVec3::new(6144, 0, -2048)));
    assert_eq!(residency.epoch, 2);
}

#[test]
fn packed_faces_stay_current_across_a_rebase() {
    let mut residency = Residency::new(100 * FACE_BYTES, 100 * FACE_BYTES, STRIDE);
    residency.follow_camera(DVec3::ZERO);
    let placement = residency.place(entity(1), &plan(10)).unwrap();
    residency.commit(entity(1), &placement, &plan(10), [0; 3]);
    assert!(residency.follow_camera(DVec3::new(6000.0, 0.0, 0.0)));
    assert_ne!(residency.sections[&entity(1)].epoch, residency.epoch);
    residency.keep_faces_across_rebase();
    assert_eq!(residency.sections[&entity(1)].epoch, residency.epoch);
    assert_eq!(residency.pending_len(), 0, "nothing re-expands");
}

/// Draw lists skip walking the sections while the revision holds, so every change to what
/// they list moves it and nothing else does.
#[test]
fn the_revision_moves_exactly_when_sections_or_the_epoch_change() {
    let mut residency = Residency::new(100 * FACE_BYTES, 100 * FACE_BYTES, STRIDE);
    let mut last = residency.revision();
    let mut moved = |residency: &Residency| {
        let changed = residency.revision() != last;
        last = residency.revision();
        changed
    };
    residency.follow_camera(DVec3::ZERO);
    assert!(moved(&residency), "a new origin starts an epoch");
    let placement = residency.place(entity(1), &plan(10)).unwrap();
    residency.commit(entity(1), &placement, &plan(10), [0; 3]);
    assert!(moved(&residency), "a commit adds a section");
    residency.enqueue(entity(2));
    residency.observe_frame(false);
    assert!(!residency.follow_camera(DVec3::ONE));
    assert!(
        !moved(&residency),
        "queueing and a camera within range list nothing new"
    );
    residency.remove(entity(3));
    assert!(
        !moved(&residency),
        "removing a section that is not resident"
    );
    residency.evict(entity(1));
    assert!(moved(&residency), "an eviction drops a section");
}

#[test]
fn the_queue_holds_each_section_once_and_forgets_removed_ones() {
    let mut residency = Residency::new(1 << 20, 1 << 20, STRIDE);
    residency.enqueue_all([entity(1), entity(2), entity(1)]);
    residency.remove(entity(2));
    assert_eq!(residency.pending_len(), 1);
    assert_eq!(residency.take_queue(), [entity(1)]);
    assert_eq!(residency.pending_len(), 0);
    residency.wait(entity(3), [0; 3]);
    residency.enqueue(entity(3));
    assert_eq!(
        residency.pending_len(),
        1,
        "a queued section does not also wait"
    );
}

#[test]
fn over_budget_nearer_sections_evict_the_farthest_and_farther_ones_wait() {
    // Room for exactly two sections of 100 faces.
    let mut residency = Residency::new(1 << 30, 200 * FACE_BYTES, STRIDE);
    let eye = DVec3::new(8.0, 8.0, 8.0);
    let at = |x: i32| [x, 0, 0];
    let place = |residency: &mut Residency, id: u32, x: i32, eviction: &mut Eviction| {
        let near = Some((eye, section_distance(at(x), eye)));
        let placement = residency.place_nearest(entity(id), &plan(100), near, eviction)?;
        residency.commit(entity(id), &placement, &plan(100), at(x));
        Some(placement)
    };
    let mut eviction = Eviction::default();
    assert!(place(&mut residency, 1, 160, &mut eviction).is_some());
    assert!(place(&mut residency, 2, 320, &mut eviction).is_some());
    // A nearer section takes the farthest one's room; that one waits.
    let mut eviction = Eviction::default();
    assert!(place(&mut residency, 3, 0, &mut eviction).is_some());
    assert!(residency.sections.contains_key(&entity(1)));
    assert!(!residency.sections.contains_key(&entity(2)));
    assert_eq!(residency.pending().collect::<Vec<_>>(), [entity(2)]);
    // A farther section never evicts nearer ones.
    let mut eviction = Eviction::default();
    assert!(place(&mut residency, 4, 480, &mut eviction).is_none());
    assert!(residency.sections.contains_key(&entity(1)));
    assert!(residency.sections.contains_key(&entity(3)));
    // Without a camera nothing is evicted.
    assert_eq!(
        residency.place_nearest(entity(5), &plan(100), None, &mut Eviction::default()),
        None
    );
    // Freed room brings waiting sections back to the queue.
    residency.remove(entity(1));
    assert!(
        requested(&mut residency).is_empty(),
        "nothing asks again yet"
    );
    residency.retry_waiting();
    assert_eq!(requested(&mut residency), [entity(2)]);
}

#[test]
fn draw_origin_slots_are_reused_and_survive_a_failed_replacement() {
    let mut residency = Residency::new(100 * FACE_BYTES, 100 * FACE_BYTES, STRIDE);
    let commit = |residency: &mut Residency, id: u32, faces: u32| {
        let placement = residency.place(entity(id), &plan(faces)).unwrap();
        residency.commit(entity(id), &placement, &plan(faces), [0; 3])
    };
    assert_eq!(commit(&mut residency, 1, 10), 0);
    assert_eq!(commit(&mut residency, 2, 10), 1);
    // A replacement that does not fit keeps the section's slot with its old faces.
    assert_eq!(residency.place(entity(1), &plan(101)), None);
    assert_eq!(residency.sections[&entity(1)].slot, 0);
    // A replacement that fits gives the old slot back and takes the free one.
    assert_eq!(commit(&mut residency, 1, 20), 0);
    residency.remove(entity(2));
    assert_eq!(commit(&mut residency, 3, 10), 1);
    assert_eq!(residency.slot_count(), 2);
}

#[test]
fn a_page_whose_faces_fit_elsewhere_drains_and_goes() {
    let mut residency = Residency::new(100 * FACE_BYTES, 1 << 30, STRIDE);
    let commit = |residency: &mut Residency, id: u32, faces: u32| {
        let placement = residency.place(entity(id), &plan(faces)).unwrap();
        residency.commit(entity(id), &placement, &plan(faces), [id as i32; 3]);
        placement.page
    };
    // Three pages: [60, 40], [90], [50] faces.
    assert_eq!(commit(&mut residency, 1, 60), 0);
    assert_eq!(commit(&mut residency, 2, 40), 0);
    assert_eq!(commit(&mut residency, 3, 90), 1);
    assert_eq!(commit(&mut residency, 4, 50), 2);
    // Freeing 60 faces of page 0 leaves 60 + 10 + 50 free: page 0's 40 fit elsewhere.
    residency.remove(entity(1));
    residency.enqueue(entity(3));
    settle(&mut residency);
    assert!(!residency.start_draining(), "nothing may be pending");
    assert_eq!(residency.take_queue(), [entity(3)]);
    assert!(residency.start_draining());
    assert_eq!(residency.take_queue(), [entity(2)]);
    assert_eq!(
        residency.finish_draining(),
        None,
        "page 0 still holds faces"
    );
    // The moved section lands on page 2, not back on page 0.
    assert_eq!(commit(&mut residency, 2, 40), 2);
    assert_eq!(residency.finish_draining(), Some(0));
    assert_eq!(residency.pages.len(), 2);
    assert_eq!(
        residency.sections[&entity(3)].page,
        0,
        "later pages renumber"
    );
    assert_eq!(residency.sections[&entity(2)].page, 1);
    assert_eq!(residency.sections[&entity(4)].page, 1);
}

#[test]
fn a_draining_page_takes_a_placement_nothing_else_has_room_for_and_stays() {
    let mut residency = Residency::new(100 * FACE_BYTES, 200 * FACE_BYTES, STRIDE);
    // Page 0: 50 + 50 faces; page 1: 20.
    for (id, faces) in [(1, 50), (2, 50), (3, 20)] {
        let placement = residency.place(entity(id), &plan(faces)).unwrap();
        residency.commit(entity(id), &placement, &plan(faces), [0; 3]);
    }
    residency.remove(entity(1));
    settle(&mut residency);
    assert!(
        residency.start_draining(),
        "page 1's 20 faces fit in page 0's 50"
    );
    assert_eq!(residency.take_queue(), [entity(3)]);
    // 70 faces fit only in the draining page, which then stays.
    let fallback = residency.place(entity(4), &plan(70)).unwrap();
    assert_eq!((fallback.page, fallback.new_page), (1, false));
    assert_eq!(residency.finish_draining(), None, "draining was given up");
}

#[test]
fn pages_drain_only_once_streaming_settles() {
    let mut residency = Residency::new(100 * FACE_BYTES, 1 << 30, STRIDE);
    for (id, faces) in [(1, 60), (2, 40), (3, 30)] {
        let placement = residency.place(entity(id), &plan(faces)).unwrap();
        residency.commit(entity(id), &placement, &plan(faces), [0; 3]);
    }
    residency.remove(entity(1));
    settle(&mut residency);
    residency.observe_frame(true);
    for _ in 1..DRAIN_SETTLED_FRAMES {
        residency.observe_frame(false);
    }
    assert!(
        !residency.start_draining(),
        "a section arrived or left within the last DRAIN_SETTLED_FRAMES frames"
    );
    residency.observe_frame(false);
    assert!(residency.start_draining());
    assert_eq!(residency.take_queue(), [entity(3)]);
}

#[test]
fn oversized_nearest_section_preserves_residents_and_can_retry_after_a_change() {
    let mut residency = Residency::new(100 * FACE_BYTES, 200 * FACE_BYTES, STRIDE);
    let far = entity(1);
    let near = entity(2);
    let placement = residency.place(far, &plan(100)).unwrap();
    residency.commit(far, &placement, &plan(100), [320, 0, 0]);
    let previous = residency.sections[&far].clone();
    let mut eviction = Eviction::default();
    assert!(
        residency
            .place_nearest(near, &plan(101), Some((DVec3::ZERO, 0.0)), &mut eviction)
            .is_none()
    );
    assert_eq!(residency.sections.get(&far), Some(&previous));
    assert!(residency.has_unplaceable());
    residency.wait(near, [0; 3]);
    residency.enqueue(near);
    assert_eq!(residency.take_queue(), [near]);
    assert!(
        residency
            .place_nearest(near, &plan(100), Some((DVec3::ZERO, 0.0)), &mut eviction)
            .is_some()
    );
    assert_eq!(residency.sections.get(&far), Some(&previous));
    assert!(!residency.has_unplaceable());
}

#[test]
fn a_request_larger_than_the_total_budget_cannot_evict_residents() {
    let mut residency = Residency::new(200 * FACE_BYTES, 100 * FACE_BYTES, STRIDE);
    let placement = residency.place(entity(1), &plan(10)).unwrap();
    residency.commit(entity(1), &placement, &plan(10), [320, 0, 0]);
    assert!(
        residency
            .place_nearest(
                entity(2),
                &plan(101),
                Some((DVec3::ZERO, 0.0)),
                &mut Eviction::default()
            )
            .is_none()
    );
    assert!(residency.sections.contains_key(&entity(1)));
}

#[test]
fn a_budget_change_retries_unplaceable_sections_without_evicting_other_pages() {
    let mut residency = Residency::new(200 * FACE_BYTES, 100 * FACE_BYTES, STRIDE);
    let placement = residency.place(entity(1), &plan(10)).unwrap();
    residency.commit(entity(1), &placement, &plan(10), [320, 0, 0]);
    let mut eviction = Eviction::default();
    let near = Some((DVec3::ZERO, 0.0));
    assert!(
        residency
            .place_nearest(entity(2), &plan(101), near, &mut eviction)
            .is_none()
    );
    assert!(residency.has_unplaceable());
    residency.wait(entity(2), [0; 3]);
    residency.set_budget(200 * FACE_BYTES);
    assert_eq!(requested(&mut residency), [entity(2)]);
    assert!(
        residency
            .place_nearest(entity(2), &plan(101), near, &mut eviction)
            .is_none()
    );
    assert!(
        residency.sections.contains_key(&entity(1)),
        "the existing small page cannot grow by eviction"
    );
    residency.wait(entity(2), [0; 3]);
    residency.set_budget(201 * FACE_BYTES);
    assert_eq!(requested(&mut residency), [entity(2)]);
    assert!(
        residency
            .place_nearest(entity(2), &plan(101), near, &mut eviction)
            .is_some()
    );
    assert!(!residency.has_unplaceable());
    assert!(residency.sections.contains_key(&entity(1)));
    residency.remove(entity(2));
    assert!(!residency.has_unplaceable());
}

#[test]
fn almost_full_pages_decline_draining_without_unsigned_underflow() {
    let mut residency = Residency::new(100 * FACE_BYTES, 200 * FACE_BYTES, STRIDE);
    for id in 1..=2 {
        let placement = residency.place(entity(id), &plan(90)).unwrap();
        residency.commit(entity(id), &placement, &plan(90), [0; 3]);
    }
    settle(&mut residency);
    assert!(!residency.start_draining());
    assert!(residency.take_queue().is_empty());
}

#[test]
fn a_failed_fragmented_drain_waits_for_space_to_change() {
    let mut residency = Residency::new(100 * FACE_BYTES, 300 * FACE_BYTES, STRIDE);
    for (id, faces) in [(1, 40), (2, 70), (3, 70)] {
        let placement = residency.place(entity(id), &plan(faces)).unwrap();
        residency.commit(entity(id), &placement, &plan(faces), [0; 3]);
    }
    settle(&mut residency);
    assert!(residency.start_draining());
    assert_eq!(residency.take_queue(), [entity(1)]);
    let placement = residency.place(entity(1), &plan(40)).unwrap();
    assert_eq!(placement.page, 0);
    residency.commit(entity(1), &placement, &plan(40), [0; 3]);
    for _ in 0..DRAIN_SETTLED_FRAMES * 2 {
        residency.observe_frame(false);
        assert!(!residency.start_draining());
        assert!(residency.take_queue().is_empty());
    }
    let unchanged = residency.place(entity(2), &plan(70)).unwrap();
    residency.commit(entity(2), &unchanged, &plan(70), [0; 3]);
    assert!(
        !residency.start_draining(),
        "same-size replacement kept the same free ranges"
    );
    let placement = residency.place(entity(2), &plan(50)).unwrap();
    residency.commit(entity(2), &placement, &plan(50), [0; 3]);
    assert!(
        residency.start_draining(),
        "a replacement changed the free ranges"
    );
}

#[test]
fn failed_drains_keep_all_queued_movers_blocked() {
    let mut residency = Residency::new(100 * FACE_BYTES, 600 * FACE_BYTES, STRIDE);
    for (id, faces) in [
        (1, 20),
        (2, 20),
        (3, 90),
        (4, 90),
        (5, 90),
        (6, 90),
        (7, 90),
    ] {
        let placement = residency.place(entity(id), &plan(faces)).unwrap();
        residency.commit(entity(id), &placement, &plan(faces), [0; 3]);
    }
    settle(&mut residency);
    assert!(residency.start_draining());
    let movers = residency.take_queue();
    assert_eq!(movers.len(), 2);
    for mover in movers {
        let placement = residency.place(mover, &plan(20)).unwrap();
        assert_eq!(placement.page, 0);
        residency.commit(mover, &placement, &plan(20), [0; 3]);
    }
    assert!(
        !residency.start_draining(),
        "later queued movers did not change free space"
    );
    assert!(residency.take_queue().is_empty());
}

#[test]
fn resident_shrink_retries_sections_waiting_for_room() {
    let mut residency = Residency::new(100 * FACE_BYTES, 100 * FACE_BYTES, STRIDE);
    let first = residency.place(entity(1), &plan(90)).unwrap();
    residency.commit(entity(1), &first, &plan(90), [0; 3]);
    assert!(residency.place(entity(2), &plan(20)).is_none());
    residency.wait(entity(2), [0; 3]);
    let smaller = residency.place(entity(1), &plan(70)).unwrap();
    residency.commit(entity(1), &smaller, &plan(70), [0; 3]);
    assert_eq!(requested(&mut residency), [entity(2)]);
    assert!(residency.place(entity(2), &plan(20)).is_some());
}

/// While the view is over budget, sections keep arriving at its far edge and are refused too.
/// The pack's fog distance must follow the nearest section left out, not the latest refused.
#[test]
fn far_arrivals_refused_room_leave_the_horizon_at_the_nearest_section_left_out() {
    let mut residency = Residency::new(1 << 30, 200 * FACE_BYTES, STRIDE);
    let eye = DVec3::splat(8.0);
    let blocks = [(1, 0), (2, 160), (3, 320)];
    // Arrivals from entity 10 on stand at the edge of the view.
    let origin = |entity_: Entity| {
        let known = blocks.iter().find(|(id, _)| entity(*id) == entity_);
        [known.map_or(800, |(_, x)| *x), 0, 0]
    };
    let mut horizon = None;
    for (id, _) in blocks {
        residency.enqueue(entity(id));
    }
    for frame in 0..40 {
        // Most frames bring arrivals alone; some also let every waiting section ask again.
        residency.enqueue(entity(10 + frame));
        if frame % 5 == 4 {
            residency.retry_waiting();
        }
        let mut requests = residency.take_requests(Some(eye), |entity| Some(origin(entity)));
        let mut eviction = Eviction::default();
        while let Some(Reverse(request)) = requests.pop() {
            let near = Some((eye, request.distance()));
            let entity = request.entity;
            match residency.place_nearest(entity, &plan(100), near, &mut eviction) {
                Some(placement) => {
                    residency.commit(entity, &placement, &plan(100), request.origin);
                }
                None => {
                    requests.push(Reverse(request));
                    residency.refuse(requests);
                    break;
                }
            }
        }
        let nearest = residency.nearest_left_out(eye);
        horizon = settled_horizon(horizon, nearest, 1040.0, 1.0 / 60.0);
        assert_eq!(
            horizon,
            Some((320.0 - SECTION_RADIUS) as f32),
            "frame {frame}"
        );
    }
    assert!(residency.sections.contains_key(&entity(1)));
    assert!(residency.sections.contains_key(&entity(2)));
}

/// A view that only just fits its budget leaves a section out every few frames.
#[test]
fn the_horizon_moves_in_at_once_and_out_gradually() {
    let settle = |held, nearest| settled_horizon(held, nearest, 1040.0, 0.1);
    assert_eq!(settle(None, None), None);
    assert_eq!(settle(None, Some(490.0)), Some(490.0));
    assert_eq!(settle(Some(490.0), Some(300.0)), Some(300.0));
    let step = HORIZON_RELEASE * 0.1;
    assert_eq!(settle(Some(300.0), Some(490.0)), Some(300.0 + step));
    assert_eq!(settle(Some(489.5), Some(490.0)), Some(490.0));
    assert_eq!(settle(Some(1039.5), None), None, "past the pack's far");
    let mut horizon = None;
    for frame in 0..200 {
        horizon = settle(horizon, (frame % 3 == 0).then_some(490.0));
        let held = horizon.expect("held between refusals");
        assert!((490.0..=490.0 + 3.0 * step).contains(&held));
    }
}

/// A retry can outlast a frame's expansion budget; the sections it has not reached stay parked
/// and ask again next frame, nearest first.
#[test]
fn a_deferred_retry_resumes_without_queueing_the_waiting_sections() {
    let mut residency = Residency::new(1 << 30, 1000 * FACE_BYTES, STRIDE);
    let eye = Some(DVec3::splat(8.0));
    for (id, x) in [(1, 480), (2, 160), (3, 320)] {
        residency.wait(entity(id), [x, 0, 0]);
    }
    residency.retry_waiting();
    residency.enqueue(entity(4));
    let mut requests = residency.take_requests(eye, |_| Some([800, 0, 0]));
    let Reverse(first) = requests.pop().unwrap();
    assert_eq!((first.entity, first.origin), (entity(2), [160, 0, 0]));
    let placement = residency.place(first.entity, &plan(10)).unwrap();
    residency.commit(first.entity, &placement, &plan(10), first.origin);
    residency.defer(requests);
    assert_eq!(residency.waiting_len(), 2, "the placed section left");
    assert_eq!(residency.pending_len(), 3);

    let requests = residency.take_requests(eye, |_| Some([800, 0, 0]));
    let order: Vec<_> = requests
        .into_sorted_vec()
        .into_iter()
        .rev()
        .map(|Reverse(request)| request.entity)
        .collect();
    assert_eq!(order, [entity(3), entity(1), entity(4)]);
    assert!(requested(&mut residency).is_empty(), "the retry is over");
}

#[test]
fn sections_that_still_draw_or_fit_no_page_leave_no_horizon() {
    let mut residency = Residency::new(100 * FACE_BYTES, 100 * FACE_BYTES, STRIDE);
    let eye = DVec3::splat(8.0);
    let placement = residency.place(entity(1), &plan(100)).unwrap();
    residency.commit(entity(1), &placement, &plan(100), [160, 0, 0]);
    residency.wait(entity(1), [160, 0, 0]);
    assert_eq!(
        residency.nearest_left_out(eye),
        None,
        "its old faces still draw"
    );
    let near = Some((eye, 0.0));
    let mut eviction = Eviction::default();
    assert_eq!(
        residency.place_nearest(entity(2), &plan(101), near, &mut eviction),
        None
    );
    residency.wait(entity(2), [0; 3]);
    assert_eq!(
        residency.nearest_left_out(eye),
        None,
        "the native scene stands in for it"
    );
    residency.evict(entity(1));
    assert_eq!(
        residency.nearest_left_out(eye),
        Some((160.0 - SECTION_RADIUS) as f32)
    );
}

#[test]
fn shader_budget_tracks_shared_memory_and_the_working_set() {
    let budget = |physical_bytes, recommended_working_set_bytes| {
        geometry_budget(
            GraphicsMemory {
                physical_bytes,
                recommended_working_set_bytes,
                dedicated_bytes: 0,
            },
            false,
        )
    };
    assert_eq!(budget(24 << 30, None), 3 << 30);
    assert_eq!(budget(8 << 30, None), 1 << 30);
    assert_eq!(budget(0, None), 512 << 20);
    assert_eq!(budget(2 << 30, None), 512 << 20);
    assert_eq!(budget(64 << 30, None), 4 << 30);
    assert_eq!(budget(24 << 30, Some(2 << 30)), 2 << 30);
    assert_eq!(budget(2 << 30, Some(256 << 20)), 256 << 20);
}

#[test]
fn shader_budget_prefers_discrete_memory() {
    let budget = |dedicated_bytes| {
        device_geometry_budget(GraphicsMemory {
            physical_bytes: 64 << 30,
            dedicated_bytes,
            recommended_working_set_bytes: None,
        })
    };
    assert_eq!(budget(16 << 30), 2 << 30);
    assert_eq!(budget(1 << 30), 256 << 20);
    assert_eq!(budget(48 << 30), 4 << 30);
}

#[test]
fn fragmented_eviction_keeps_every_resident_when_no_contiguous_span_fits() {
    let mut residency = Residency::new(100 * FACE_BYTES, 100 * FACE_BYTES, STRIDE);
    for (id, faces, x) in [(1, 40, 320), (2, 20, 0), (3, 40, 160)] {
        let placement = residency.place(entity(id), &plan(faces)).unwrap();
        residency.commit(entity(id), &placement, &plan(faces), [x, 0, 0]);
    }
    let before = residency.sections.clone();
    let revision = residency.revision();
    let mut eviction = Eviction::default();
    let near = Some((DVec3::ZERO, section_distance([16, 0, 0], DVec3::ZERO)));
    assert_eq!(
        residency.place_nearest(entity(4), &plan(50), near, &mut eviction),
        None
    );
    assert_eq!(residency.sections, before);
    assert_eq!(residency.revision(), revision);
    assert_eq!(residency.waiting_len(), 0);
    assert_eq!(residency.pages[0].faces.used(), 100);
    let placed = residency
        .place_nearest(entity(4), &plan(40), near, &mut eviction)
        .unwrap();
    assert_eq!(placed.faces, 0..40);
    assert_eq!(residency.waiting_len(), 1);
    assert!(residency.drawable(entity(3)));
}

#[test]
fn pressure_drain_retries_the_waiter_after_reclaiming_one_page() {
    let mut residency = Residency::new(100 * FACE_BYTES, 200 * FACE_BYTES, STRIDE);
    for (id, faces) in [(1, 20), (2, 80), (3, 20)] {
        let placement = residency.place(entity(id), &plan(faces)).unwrap();
        residency.commit(entity(id), &placement, &plan(faces), [0; 3]);
    }
    residency.remove(entity(1));
    assert!(residency.place(entity(4), &plan(90)).is_none());
    residency.wait(entity(4), [160, 0, 0]);
    settle(&mut residency);
    assert!(residency.start_draining());
    assert!(!residency.start_draining());
    assert_eq!(requested(&mut residency), [entity(3)]);
    let moved = residency.place(entity(3), &plan(20)).unwrap();
    residency.commit(entity(3), &moved, &plan(20), [0; 3]);
    assert_eq!(residency.finish_draining(), Some(1));
    assert_eq!(requested(&mut residency), [entity(4)]);
    let placed = residency.place(entity(4), &plan(90)).unwrap();
    residency.commit(entity(4), &placed, &plan(90), [160, 0, 0]);
    assert_eq!(residency.waiting_len(), 0);
    assert_eq!(residency.capacity_faces(), 200);
}

/// A pressure retry can refuse movers that still have drawable faces on the source page.
#[test]
fn parking_a_mover_cannot_leave_a_drain_stuck() {
    let mut residency = Residency::new(100 * FACE_BYTES, 200 * FACE_BYTES, STRIDE);
    for (id, faces) in [(1, 50), (2, 50), (3, 20)] {
        let placement = residency.place(entity(id), &plan(faces)).unwrap();
        residency.commit(entity(id), &placement, &plan(faces), [0; 3]);
    }
    residency.remove(entity(1));
    settle(&mut residency);
    assert!(residency.start_draining());
    let movers = residency.take_requests(None, |_| Some([0; 3]));
    residency.refuse(movers);
    assert!(residency.drawable(entity(3)));
    assert!(
        !residency.start_draining(),
        "unchanged layout stays blocked"
    );
    residency.remove(entity(2));
    assert!(residency.start_draining(), "new free space permits a drain");
}

/// A pack with terrain shadows extending 32 blocks from the eye.
fn caves(residency: &mut Residency, eye: DVec3, changes: &[(Entity, [i32; 3], bool)]) {
    let ids = changes.iter().map(|s| s.0);
    residency.update_caves(cave_bounds(eye), ids.clone(), ids, |id| {
        changes.iter().find(|s| s.0 == id && s.2).map(|s| s.1)
    });
}

/// A bounded caster volume independent of render distance.
fn cave_bounds(eye: DVec3) -> ShadowBounds {
    let settings = super::super::shadow_cull::ShadowCullSettings {
        shadow_distance: 32.0,
        render_mul: 1.0,
        ..Default::default()
    };
    ShadowBounds::new(&settings, 256.0, [eye])
}

#[test]
fn cave_hidden_sections_only_expand_inside_the_shadow_box() {
    let mut residency = Residency::new(PAGE_BYTES, PAGE_BYTES, STRIDE);
    let sections = [
        (entity(1), [32, 32, 32], true),
        (entity(2), [0, -48, 0], true),
        (entity(3), [0, -64, 0], true),
        (entity(4), [96, 0, 0], false),
    ];
    residency.enqueue_all(sections.map(|s| s.0));
    caves(&mut residency, DVec3::ZERO, &sections);
    let requests = residency.take_requests(Some(DVec3::ZERO), |id| {
        sections.iter().find(|s| s.0 == id).map(|s| s.1)
    });
    let mut expanded = Vec::new();
    for Reverse(request) in requests {
        let faces = plan(1024);
        let placement = residency.place(request.entity, &faces).unwrap();
        residency.commit(request.entity, &placement, &faces, request.origin);
        expanded.push(request.entity);
    }
    expanded.sort_by_key(|id| id.index());
    let used = u64::from(residency.pages[0].faces.used()) * residency.face_bytes();
    assert_eq!(
        (expanded, used),
        (vec![entity(1), entity(2), entity(4)], 3 * 1024 * FACE_BYTES)
    );
}

#[test]
fn cave_hidden_waiters_leave_fog_and_wake_on_reveal_or_shadow_entry() {
    for (eye, hidden) in [(DVec3::ZERO, false), (DVec3::X * 16.0, true)] {
        let mut residency = Residency::new(PAGE_BYTES, PAGE_BYTES, STRIDE);
        let section = entity(1);
        let origin = [48, 0, 0];
        residency.wait(section, origin);
        residency.retry_waiting();
        caves(&mut residency, DVec3::ZERO, &[(section, origin, true)]);
        assert_eq!(residency.nearest_left_out(DVec3::ZERO), None);
        assert!(!residency.awaiting_expansion());
        assert!(requested(&mut residency).is_empty());
        residency.update_caves(
            cave_bounds(eye),
            [section].into_iter(),
            (!hidden).then_some(section).into_iter(),
            |_| hidden.then_some(origin),
        );
        assert_eq!(requested(&mut residency), [section]);
    }
}

#[test]
fn cave_hidden_faces_stay_cached_but_yield_to_more_distant_visible_terrain() {
    let mut residency = Residency::new(100 * FACE_BYTES, 100 * FACE_BYTES, STRIDE);
    let section = entity(1);
    let origin = [48, 0, 0];
    let placed = residency.place(section, &plan(100)).unwrap();
    residency.commit(section, &placed, &plan(100), origin);
    let revision = residency.revision();
    for hidden in [true, false, true] {
        caves(&mut residency, DVec3::ZERO, &[(section, origin, hidden)]);
        assert_eq!(residency.revision(), revision);
        assert_eq!(residency.pending_len(), 0);
    }
    let visible = [160, 0, 0];
    let near = Some((DVec3::ZERO, section_distance(visible, DVec3::ZERO)));
    let placement = residency
        .place_nearest(entity(2), &plan(100), near, &mut Eviction::default())
        .unwrap();
    residency.commit(entity(2), &placement, &plan(100), visible);
    assert_eq!(residency.nearest_left_out(DVec3::ZERO), None);
    caves(&mut residency, DVec3::ZERO, &[(section, origin, false)]);
    assert_eq!(requested(&mut residency), [section]);
}

#[test]
fn mobile_shader_budget_caps_shared_memory_and_respects_lower_advice() {
    let mut memory = GraphicsMemory {
        physical_bytes: 24 << 30,
        ..Default::default()
    };
    assert_eq!(geometry_budget(memory, false), 3 << 30);
    assert_eq!(geometry_budget(memory, true), 512 << 20);
    #[cfg(any(target_os = "ios", target_os = "android"))]
    assert_eq!(device_geometry_budget(memory), 512 << 20);
    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    assert_eq!(device_geometry_budget(memory), 3 << 30);
    memory.recommended_working_set_bytes = Some(256 << 20);
    assert_eq!(geometry_budget(memory, true), 256 << 20);
}

#[test]
fn a_skipped_mesh_change_cannot_revive_stale_faces_or_force_native_fallback() {
    let mut residency = Residency::new(100 * FACE_BYTES, 100 * FACE_BYTES, STRIDE);
    let section = entity(1);
    let origin = [64, 0, 0];
    let placement = residency.place(section, &plan(100)).unwrap();
    residency.commit(section, &placement, &plan(100), origin);
    caves(&mut residency, DVec3::ZERO, &[(section, origin, true)]);
    residency.enqueue(section);
    assert!(!residency.drawable(section));
    assert!(requested(&mut residency).is_empty());
    caves(&mut residency, DVec3::ZERO, &[(section, origin, false)]);
    assert_eq!(requested(&mut residency), [section]);
    assert!(residency.place(section, &plan(101)).is_none());
    residency.wait(section, origin);
    assert!(residency.has_unplaceable());
    caves(&mut residency, DVec3::ZERO, &[(section, origin, true)]);
    assert!(!residency.has_unplaceable());
    residency.remove(section);
    caves(&mut residency, DVec3::ZERO, &[(section, origin, false)]);
    assert_eq!(residency.pending_len(), 0);
}

#[test]
fn unchanged_shadow_coverage_only_checks_changed_sections() {
    let mut residency = Residency::new(PAGE_BYTES, PAGE_BYTES, STRIDE);
    let initial = DVec3::splat(0.25);
    caves(&mut residency, initial, &[(entity(1), [64, 0, 0], true)]);
    residency.update_caves(
        cave_bounds(DVec3::splat(15.75)),
        [entity(1)].into_iter(),
        std::iter::empty(),
        |_| panic!("unchanged section revisited"),
    );
    assert!(requested(&mut residency).is_empty());
}

//! Reuse of translucent face orders across rebuilds of one view's lists.

use super::*;
use crate::shaderpack::geometry::jobs::SectionPlan;
use crate::shaderpack::geometry::residency::Residency;
use bevy::prelude::Entity;

const SECTION_FACES: u32 = 8;

/// `count` faces from `first` on, scattered over the section at `origin` by `seed`.
fn scattered_faces(origin: [i32; 3], first: u32, count: u32, seed: u32) -> Vec<MixedFace> {
    (0..count)
        .map(|face| {
            let spread = |step: u32| ((face * step + seed * 5) % 16) as f32 + 0.5;
            MixedFace {
                stream: if face % 3 == 0 {
                    MixedStream::Water
                } else {
                    MixedStream::Model
                },
                index: first + face,
                centroid: Vec3::from_array(origin.map(|axis| axis as f32))
                    + Vec3::new(spread(7), spread(11), spread(3)),
                stable: [face, 0],
            }
        })
        .collect()
}

/// A translucent-only section at chunk `chunk`, whose stamp also picks its page and faces.
fn section(stamp: u32, chunk: [i32; 3]) -> ResidentFaces {
    let origin = chunk.map(|axis| axis * 16);
    let first = stamp * SECTION_FACES;
    let faces = first..first + SECTION_FACES;
    ResidentFaces {
        translucent: scattered_faces(origin, first, SECTION_FACES, stamp),
        page: (stamp % 2) as usize,
        faces: faces.clone(),
        categories: [first..first, first..first, faces],
        facing: Default::default(),
        origin,
        epoch: 1,
        generation: 0,
        stamp: u64::from(stamp),
        slot: stamp,
    }
}

fn inputs(sections: &[ResidentFaces], eye: DVec3) -> DrawInputs<'_> {
    DrawInputs::new(sections.iter(), Some(eye), 1, 0, None)
}

fn listed(residency: &Residency) -> DrawInputs<'_> {
    DrawInputs::new(
        residency.sections.values(),
        Some(DVec3::splat(8.0)),
        residency.epoch,
        residency.generation,
        None,
    )
}

fn noop_gpu() -> (RenderDevice, RenderQueue) {
    let (device, queue) = wgpu::Device::noop(&Default::default());
    (RenderDevice::from(device), RenderQueue::new(queue))
}

/// Brings `draws` to `inputs` as a camera view does, returning the index range uploaded.
fn advance(
    draws: &mut ViewDraws,
    inputs: &DrawInputs<'_>,
    (device, queue): &(RenderDevice, RenderQueue),
) -> Range<usize> {
    let key = inputs.key();
    if let Some(written) = draws.refresh_indices(inputs, key, queue) {
        return written;
    }
    let next = draws.rebuild(inputs);
    draws.replace(next, key, device, queue, false)
}

/// Stamps of the sections a rebuild for `inputs` sorts instead of copying: every held index is
/// replaced by one no sort produces, so copied orders show.
fn resorted(draws: &ViewDraws, inputs: &DrawInputs<'_>) -> Vec<u64> {
    const COPIED: u32 = u32::MAX;
    let marked = ViewDraws {
        translucent_indices: vec![COPIED; draws.translucent_indices.len()],
        orders: draws.orders.clone(),
        ..Default::default()
    };
    let rebuilt = marked.rebuild(inputs);
    inputs
        .sections
        .iter()
        .map(|section| section.stamp)
        .filter(|stamp| {
            let indices = rebuilt.orders[stamp].indices.clone();
            !rebuilt.translucent_indices[indices].contains(&COPIED)
        })
        .collect()
}

fn held_stamps(draws: &ViewDraws) -> Vec<u64> {
    let mut stamps: Vec<_> = draws.orders.keys().copied().collect();
    stamps.sort_unstable();
    stamps
}

/// Fails unless `draws` lists exactly what building `inputs` from nothing lists.
fn assert_full_sort(draws: &ViewDraws, inputs: &DrawInputs<'_>) {
    let full = ViewDraws::build(inputs);
    let commands = |draws: &ViewDraws| {
        draws
            .commands
            .iter()
            .map(|command| command.as_bytes().to_vec())
            .collect::<Vec<_>>()
    };
    assert_eq!(draws.translucent_indices, full.translucent_indices);
    assert_eq!(commands(draws), commands(&full));
    assert_eq!(draws.runs, full.runs);
}

/// Reused orders must match a full sort at every step of a camera crossing many sections.
#[test]
fn incremental_rebuilds_match_a_full_sort_along_a_camera_path() {
    let sections: Vec<_> = (0..30_u32)
        .map(|stamp| {
            let at = |step: u32| step as i32;
            section(
                stamp,
                [at(stamp % 5) - 2, at(stamp / 5 % 2), at(stamp / 10) - 1],
            )
        })
        .collect();
    let gpu = noop_gpu();
    let mut draws = ViewDraws::default();
    let mut reused = 0;
    for step in 0..300 {
        let eye = DVec3::new(-20.0, 3.0, 5.0) + DVec3::new(0.25, 0.125, 0.0625) * f64::from(step);
        let inputs = inputs(&sections, eye);
        reused += sections.len() - resorted(&draws, &inputs).len();
        advance(&mut draws, &inputs, &gpu);
        assert_full_sort(&draws, &inputs);
    }
    assert!(reused > 0, "the path must exercise reused orders");
}

/// One near section following the camera must not re-sort the far ones.
#[test]
fn only_sections_whose_order_class_changed_are_sorted_again() {
    let sections = [
        section(0, [0, 0, 0]),
        section(1, [4, 0, 0]),
        section(2, [-4, 0, 0]),
        section(3, [0, 0, 4]),
    ];
    let gpu = noop_gpu();
    let mut draws = ViewDraws::default();
    let start = inputs(&sections, DVec3::splat(8.0));
    assert_eq!(resorted(&draws, &start), [0, 1, 2, 3]);
    advance(&mut draws, &start, &gpu);
    assert!(resorted(&draws, &start).is_empty());

    let nearby = inputs(&sections, DVec3::new(9.0, 8.0, 8.0));
    assert_eq!(resorted(&draws, &nearby), [0]);
    advance(&mut draws, &nearby, &gpu);
    assert_full_sort(&draws, &nearby);

    // One section over in x: section 0 turns far and section 3 changes direction.
    let crossed = inputs(&sections, DVec3::new(24.0, 8.0, 8.0));
    assert_eq!(resorted(&draws, &crossed), [0, 3]);
    advance(&mut draws, &crossed, &gpu);
    assert_full_sort(&draws, &crossed);
}

/// A near section with two faces centred at `xs` along the x axis.
fn near_pair(xs: [f32; 2]) -> ResidentFaces {
    let mut near = section(0, [0, 0, 0]);
    near.translucent.truncate(2);
    for (face, x) in near.translucent.iter_mut().zip(xs) {
        face.centroid = Vec3::new(x, 8.0, 8.0);
    }
    near
}

/// Camera motion too small to change the near class must still outdate a list it reorders.
#[test]
fn near_orders_follow_the_camera_within_its_quantum() {
    let sections = [near_pair([7.5, 8.5])];
    let [before, after] = [7.999, 8.001].map(|x| DVec3::new(x, 8.0, 8.0));
    let class =
        |eye: DVec3| TransparentFaceMetric::new(eye.as_vec3()).class(SubChunkKey::new(0, 0, 0, 0));
    assert_eq!(class(before), class(after));
    let gpu = noop_gpu();
    let mut draws = ViewDraws::default();
    advance(&mut draws, &inputs(&sections, before), &gpu);
    let moved = inputs(&sections, after);
    assert_eq!(inputs(&sections, before).key(), moved.key());
    assert!(!advance(&mut draws, &moved, &gpu).is_empty());
    assert_full_sort(&draws, &moved);
}

#[test]
fn near_face_changes_retain_opaque_commands_and_indirect_storage() {
    let solid = |stamp, z| {
        let mut solid = section(stamp, [0, 0, z]);
        solid.translucent.clear();
        let end = solid.faces.end;
        solid.categories = [solid.faces.clone(), end..end, end..end];
        solid.facing[0][FACING_REST] = solid.faces.clone();
        solid
    };
    let sections = [near_pair([7.5, 8.5]), solid(1, 1), solid(3, 2)];
    let (device, queue) = noop_gpu();
    let start = inputs(&sections, DVec3::new(7.0, 8.0, 8.0));
    let mut draws = ViewDraws::default();
    draws.replace(ViewDraws::build(&start), start.key(), &device, &queue, true);
    let indirect = draws.indirect.as_ref().unwrap().id();
    let moved = inputs(&sections, DVec3::new(9.0, 8.0, 8.0));
    assert_ne!(start.key(), moved.key());
    let written = draws.refresh_indices(&moved, moved.key(), &queue).unwrap();
    assert_eq!(written, 0..2 * FACE_INDICES.len());
    assert_eq!(draws.indirect.as_ref().unwrap().id(), indirect);
    assert_full_sort(&draws, &moved);
    let crossed = inputs(&sections, DVec3::new(17.0, 8.0, 8.0));
    assert!(
        draws
            .refresh_indices(&crossed, crossed.key(), &queue)
            .is_none()
    );
}

/// A rebuild another section forces must not keep a near order sorted from elsewhere in the
/// camera quantum.
#[test]
fn near_orders_are_reused_only_at_the_exact_camera() {
    // The second turns near as the camera enters block 12.
    let sections = [near_pair([11.5, 12.5]), section(1, [1, 0, 0])];
    let gpu = noop_gpu();
    let mut draws = ViewDraws::default();
    let before = DVec3::new(11.999, 8.0, 8.0);
    let after = DVec3::new(12.001, 8.0, 8.0);
    let class =
        |eye: DVec3| TransparentFaceMetric::new(eye.as_vec3()).class(SubChunkKey::new(0, 0, 0, 0));
    assert_eq!(class(before), class(after));
    advance(&mut draws, &inputs(&sections, before), &gpu);
    let moved = inputs(&sections, after);
    assert!(!draws.is_current(moved.key()));
    assert_eq!(resorted(&draws, &moved), [0, 1]);
    advance(&mut draws, &moved, &gpu);
    assert_full_sort(&draws, &moved);
}

/// Indices the buffer already holds must not be written again.
#[test]
fn unchanged_orders_are_not_uploaded_again() {
    let along_x = |stamp, chunk: [i32; 3]| {
        let mut section = section(stamp, chunk);
        section.translucent.truncate(3);
        for (face, x) in section.translucent.iter_mut().zip([2.0, 8.0, 14.0]) {
            face.centroid =
                Vec3::from_array(section.origin.map(|axis| axis as f32)) + Vec3::new(x, 8.0, 8.0);
        }
        section
    };
    let mut sections = vec![along_x(0, [0, 0, 0]), along_x(1, [4, 0, 0])];
    let section_indices = 3 * FACE_INDICES.len();
    let at = |x| DVec3::new(x, 8.0, 8.0);
    let gpu = noop_gpu();
    let mut draws = ViewDraws::default();
    let first = inputs(&sections, at(0.0));
    assert_eq!(advance(&mut draws, &first, &gpu), 0..2 * section_indices);
    assert!(draws.is_current(inputs(&sections, at(0.0)).key()));
    assert!(advance(&mut draws, &first, &gpu).is_empty());

    // The near section is sorted again but keeps its order.
    let nudged = inputs(&sections, at(0.25));
    assert!(!draws.is_current(nudged.key()));
    assert_eq!(resorted(&draws, &nudged), [0]);
    assert!(advance(&mut draws, &nudged, &gpu).is_empty());

    // Its order reverses: only its indices, drawn last, are written.
    let beyond = inputs(&sections, at(15.0));
    assert_eq!(
        advance(&mut draws, &beyond, &gpu),
        section_indices..2 * section_indices
    );

    // The extension fits in the rounded capacity, so its shared prefix stays on the GPU.
    let buffer = draws.translucent_buffer.as_ref().unwrap();
    let original = buffer.id();
    assert_eq!(
        buffer.size(),
        (2 * section_indices * size_of::<u32>()).next_power_of_two() as u64
    );
    let held = draws.translucent_indices.clone();
    let mut nearest = sections[0].translucent[0].clone();
    nearest.index = 3;
    nearest.stable = [3, 0];
    nearest.centroid.x = 15.0;
    sections[0].translucent.push(nearest);
    sections[0].stamp = 3;
    let extended = inputs(&sections, at(15.0));
    let written = advance(&mut draws, &extended, &gpu);
    assert_eq!(
        written,
        2 * section_indices..2 * section_indices + FACE_INDICES.len()
    );
    assert_eq!(draws.translucent_buffer.as_ref().unwrap().id(), original);
    assert!(draws.translucent_indices.starts_with(&held));

    sections.extend([along_x(2, [8, 0, 0]), along_x(4, [12, 0, 0])]);
    let grown = inputs(&sections, at(15.0));
    let written = advance(&mut draws, &grown, &gpu);
    assert_eq!(
        written,
        0..sections.len() * section_indices + FACE_INDICES.len()
    );
    assert_ne!(draws.translucent_buffer.as_ref().unwrap().id(), original);
}

/// Placing a section again must drop its old order, and leaving the list must free it.
#[test]
fn replaced_and_removed_sections_leave_no_stale_orders() {
    let entities = [1, 2].map(|index| Entity::from_raw_u32(index).unwrap());
    let mut residency = Residency::new(1 << 20, 1 << 20, 28);
    residency.follow_camera(DVec3::ZERO);
    let place = |residency: &mut Residency, entity, origin, seed| {
        let mut plan = SectionPlan {
            faces: SECTION_FACES,
            categories: [0..0, 0..0, 0..SECTION_FACES],
            ..Default::default()
        };
        let placement = residency.place(entity, &plan).unwrap();
        let first = placement.faces.start;
        plan.place(first);
        residency.commit(entity, &placement, &plan, origin);
        let resident = residency.sections.get_mut(&entity).unwrap();
        resident.translucent = scattered_faces(origin, first, SECTION_FACES, seed);
        resident.stamp
    };
    let gpu = noop_gpu();
    let mut draws = ViewDraws::default();
    let near = place(&mut residency, entities[0], [0; 3], 0);
    let far = place(&mut residency, entities[1], [64, 0, 0], 1);
    advance(&mut draws, &listed(&residency), &gpu);
    assert_eq!(held_stamps(&draws), [near, far]);

    // An edit in place: the same faces range at the same camera, with other centroids.
    let edited = place(&mut residency, entities[1], [64, 0, 0], 2);
    assert_eq!(resorted(&draws, &listed(&residency)), [edited]);
    advance(&mut draws, &listed(&residency), &gpu);
    assert_full_sort(&draws, &listed(&residency));
    assert_eq!(held_stamps(&draws), [near, edited]);

    residency.evict(entities[1]);
    advance(&mut draws, &listed(&residency), &gpu);
    assert_full_sort(&draws, &listed(&residency));
    assert_eq!(held_stamps(&draws), [near]);

    residency.remove(entities[0]);
    advance(&mut draws, &listed(&residency), &gpu);
    assert!(draws.orders.is_empty() && draws.translucent_indices.is_empty());
}

#[test]
fn sub_block_motion_only_uploads_each_reordered_section() {
    let mut sections = [
        near_pair([8.0, 9.0]),
        near_pair([6.0, 7.0]),
        near_pair([8.0, 9.0]),
    ];
    for (index, section) in sections.iter_mut().enumerate() {
        section.stamp = index as u64;
        section.page = index;
    }
    let (device, queue) = noop_gpu();
    let start = inputs(&sections, DVec3::new(8.499, 8.0, 8.0));
    let mut draws = ViewDraws::default();
    draws.replace(
        ViewDraws::build(&start),
        start.key(),
        &device,
        &queue,
        false,
    );
    let eye = DVec3::new(8.501, 8.0, 8.0);
    let metric = TransparentFaceMetric::new(eye.as_vec3());
    let changed: Vec<_> = sections
        .iter()
        .filter_map(|section| draws.refresh_section(section, eye.as_vec3(), metric, &queue))
        .collect();
    let count = 2 * FACE_INDICES.len();
    assert_eq!(changed, [0..count, 2 * count..3 * count]);
    assert_full_sort(&draws, &inputs(&sections, eye));
}

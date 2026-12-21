use std::hash::BuildHasher;

use super::Frame;

#[test]
fn each_frame_seeds_its_actor_index() {
    let [first, second] = [Frame::default(), Frame::default()];
    assert_ne!(
        first.index.hasher().hash_one(1_u64),
        second.index.hasher().hash_one(1_u64),
    );
}

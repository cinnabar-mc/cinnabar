//! The rule both clients use to pack terrain columns into one `SubChunkRequest`.

use render_api::sub_chunk_requests::{SUB_CHUNK_REQUEST_DISPATCH_LIMIT, sub_chunk_request_offset};

/// Whether a column of `heights` positions still fits beside `packed` others.
/// An empty packet always has room, so dispatch always progresses.
pub const fn has_room(packed: usize, heights: usize) -> bool {
    packed == 0 || packed.saturating_add(heights) <= SUB_CHUNK_REQUEST_DISPATCH_LIMIT
}

/// Chooses one packet's origin and which ordered columns it carries.
#[derive(Debug)]
pub struct SubChunkRequestPacker {
    center: [i32; 3],
    packed: usize,
}

impl SubChunkRequestPacker {
    /// Starts an empty packet around the preferred origin.
    pub const fn new(center: [i32; 3]) -> Self {
        Self { center, packed: 0 }
    }

    /// Returns the origin every admitted position is in reach of.
    pub const fn center(&self) -> [i32; 3] {
        self.center
    }

    /// Returns how many leading heights of the column at `[x, z]` join the packet. Only the first
    /// column may move the origin or be split; zero means the column belongs in the next packet.
    pub fn admit(
        &mut self,
        [x, z]: [i32; 2],
        heights: impl ExactSizeIterator<Item = i32> + Clone,
    ) -> usize {
        let total = heights.len();
        let in_reach = |center| {
            heights
                .clone()
                .take_while(|&y| sub_chunk_request_offset(center, [x, y, z]).is_some())
                .count()
        };
        let admitted = if self.packed != 0 {
            if has_room(self.packed, total) && in_reach(self.center) == total {
                total
            } else {
                0
            }
        } else {
            let mut reached = in_reach(self.center);
            if reached < total
                && let Some(first) = heights.clone().next()
            {
                self.center = [x, first, z];
                reached = in_reach(self.center);
            }
            reached.min(SUB_CHUNK_REQUEST_DISPATCH_LIMIT)
        };
        self.packed += admitted;
        admitted
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const OVERWORLD: std::ops::Range<i32> = -4..20;

    #[test]
    fn later_columns_join_only_within_127_on_every_axis() {
        let mut packer = SubChunkRequestPacker::new([0; 3]);
        assert_eq!(packer.admit([0, 0], 0..1), 1);
        assert_eq!(packer.admit([127, -127], -127..128), 255);
        for column in [[128, 0], [-128, 0], [0, 128], [0, -128]] {
            assert_eq!(packer.admit(column, 0..1), 0, "{column:?}");
        }
        assert_eq!(packer.admit([1, 0], 127..129), 0, "never split");
        assert_eq!(packer.admit([1, 0], -128..-126), 0, "never split");
        assert_eq!(packer.center(), [0; 3]);
    }

    #[test]
    fn integer_extremes_recentre_without_wrapping() {
        for (position, opposite) in [(i32::MIN, i32::MAX), (i32::MAX, i32::MIN)] {
            let mut packer = SubChunkRequestPacker::new([opposite; 3]);
            let height = std::iter::once(position);
            assert_eq!(packer.admit([position; 2], height.clone()), 1);
            assert_eq!(packer.center(), [position; 3]);
            assert_eq!(packer.admit([opposite; 2], height), 0);
        }
    }

    #[test]
    fn a_packet_holds_1024_positions_and_not_1025() {
        let mut packer = SubChunkRequestPacker::new([0; 3]);
        for x in 0..7 {
            assert_eq!(packer.admit([x, 0], 0..128), 128);
        }
        assert_eq!(packer.admit([7, 0], -1..128), 0, "1,025 positions");
        assert_eq!(packer.admit([7, 0], 0..128), 128, "1,024 positions");
        assert_eq!(packer.admit([8, 0], 0..1), 0);

        let repeated = std::iter::repeat_n(0, SUB_CHUNK_REQUEST_DISPATCH_LIMIT + 1);
        assert_eq!(
            SubChunkRequestPacker::new([0; 3]).admit([0, 0], repeated),
            SUB_CHUNK_REQUEST_DISPATCH_LIMIT
        );
    }

    #[test]
    fn only_the_first_column_splits_when_taller_than_one_packet_reaches() {
        let mut packer = SubChunkRequestPacker::new([0; 3]);
        assert_eq!(packer.admit([0, 0], -4..252), 128);
        assert_eq!(packer.center(), [0, -4, 0]);
        assert_eq!(packer.admit([1, 0], -4..252), 0);
        assert_eq!(packer.admit([1, 0], OVERWORLD), 24);

        let mut rest = SubChunkRequestPacker::new([0; 3]);
        assert_eq!(rest.admit([0, 0], 124..252), 128);
        assert_eq!(rest.center(), [0, 124, 0]);
    }

    #[test]
    fn a_distant_first_column_moves_the_origin_for_its_neighbours() {
        let mut packer = SubChunkRequestPacker::new([0; 3]);
        assert_eq!(packer.admit([300, 0], OVERWORLD), 24);
        assert_eq!(packer.center(), [300, -4, 0]);
        assert_eq!(packer.admit([310, 5], OVERWORLD), 24);
        assert_eq!(packer.admit([0, 0], OVERWORLD), 0);
        assert_eq!(packer.center(), [300, -4, 0]);
    }

    /// Both clients' dispatch tests must reproduce these wire bytes.
    #[test]
    fn packed_columns_encode_the_shared_fixture() {
        let near = [[1, 0], [0, 0], [-1, 2], [0, -1]];
        let far = [[300, 0]];
        let mut encoded = Vec::new();
        for (columns, next, center) in [
            (&near[..], Some(far[0]), [0; 3]),
            (&far[..], None, [300, -4, 0]),
        ] {
            let mut packer = SubChunkRequestPacker::new([0; 3]);
            let mut positions = Vec::new();
            for &[x, z] in columns {
                assert_eq!(packer.admit([x, z], OVERWORLD), 24);
                positions.extend(OVERWORLD.map(|y| [x, y, z]));
            }
            if let Some(next) = next {
                assert_eq!(packer.admit(next, OVERWORLD), 0);
            }
            assert_eq!(packer.center(), center);
            let packet =
                protocol::request_sub_chunks(0, packer.center(), positions.into_iter()).unwrap();
            encoded.extend_from_slice(&protocol::encode(&packet).unwrap());
        }
        assert_eq!(
            encoded,
            include_bytes!("../fixtures/sub_chunk_requests.bin")
        );
    }
}

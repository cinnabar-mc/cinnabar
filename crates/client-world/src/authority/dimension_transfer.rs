use super::*;
use world::{SUB_CHUNK_SIDE, SubChunkKey};

impl WorldAuthority {
    /// Moves the session into `change`'s dimension and queues the control that moves the player.
    /// The packet names the feet, unlike the other player moves, which name the network position.
    /// The caller drops the old dimension's terrain.
    pub fn commit_dimension_change(
        &mut self,
        sequence: u64,
        change: ChangeDimensionEvent,
    ) -> ResolvedServerPosition {
        self.reset_dimension(sequence, change.dimension);
        let [x, feet, z] = change.position;
        let resolved =
            self.resolve_position(sequence, [x, feet + protocol::PLAYER_NETWORK_OFFSET, z]);
        self.push_committed_control(CommittedControlEvent::ChangeDimension {
            sequence,
            change,
            resolved,
        });
        resolved
    }

    /// Returns where to probe destination terrain, or `None` for a non-finite position.
    /// Y outside the dimension's height becomes its loading Y; unknown heights keep the actual Y.
    #[must_use]
    pub fn dimension_transfer_probe_position(&self, mut position: [f32; 3]) -> Option<[f32; 3]> {
        if !position.into_iter().all(f32::is_finite) {
            return None;
        }
        let dimension = self.current_dimension();
        if let Some(range) = self.dimension_range(dimension) {
            let side = SUB_CHUNK_SIDE as i32;
            let minimum_y = range.base_sub_chunk_y * side;
            let maximum_y = minimum_y + range.sub_chunk_count as i32 * side;
            // Native checks the truncated signed 16-bit Y, but retains the
            // fractional coordinate when that check admits it.
            let checked_y = i32::from(position[1] as i32 as i16);
            if checked_y < minimum_y || checked_y >= maximum_y {
                position[1] = world::dimension_loading_fallback_y(dimension) as f32;
            }
        }
        Some(position)
    }

    /// Tests the surrounding area using the dimension's loading Y for out-of-range anchors.
    pub fn dimension_transfer_area_ready(&self, position: [f32; 3]) -> bool {
        let Some(position) = self.dimension_transfer_probe_position(position) else {
            return false;
        };
        let dimension = self.current_dimension();
        let Some(range) = self.dimension_range(dimension) else {
            return false;
        };
        let side = SUB_CHUNK_SIDE as i32;
        let lower = position.map(|value| ((value - side as f32).floor() as i32).div_euclid(side));
        let upper = position.map(|value| ((value + side as f32).floor() as i32).div_euclid(side));
        let lower_y = lower[1].max(range.base_sub_chunk_y);
        let upper_y = upper[1].min(range.base_sub_chunk_y + range.sub_chunk_count as i32 - 1);
        for x in lower[0]..=upper[0] {
            for z in lower[2]..=upper[2] {
                let key = ChunkKey { dimension, x, z };
                if self.terrain.is_chunk_loaded(key) {
                    continue;
                }
                if lower_y > upper_y && !self.terrain.contains_column(key) {
                    return false;
                }
                for y in lower_y..=upper_y {
                    if !self
                        .terrain
                        .is_sub_chunk_loaded(SubChunkKey { dimension, x, y, z })
                    {
                        return false;
                    }
                }
            }
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn authority() -> WorldAuthority {
        WorldAuthority::new(
            WorldBootstrap {
                local_player_unique_id: 1,
                dimension: 1,
                local_player_runtime_id: 1,
                player_position: [0.0, 4000.0, 0.0],
                world_spawn_position: [0; 3],
                air_network_id: SEQUENTIAL_AIR_NETWORK_ID,
                block_network_ids_are_hashes: false,
            },
            Arc::new(RuntimeAssets::diagnostic()),
            None,
            [0.0; 3],
            None,
        )
    }

    #[test]
    fn probe_position_replaces_only_a_y_outside_known_heights() {
        let mut authority = authority();
        let probe = |authority: &WorldAuthority, y| {
            authority.dimension_transfer_probe_position([0.5, y, -0.5])
        };
        assert_eq!(probe(&authority, -0.5), Some([0.5, -0.5, -0.5]));
        assert_eq!(probe(&authority, 4000.0), Some([0.5, 0.0, -0.5]));
        assert_eq!(probe(&authority, f32::INFINITY), None);
        authority.reset_dimension(1, 2);
        assert_eq!(probe(&authority, -1.0), Some([0.5, 50.0, -0.5]));
        authority.reset_dimension(2, 42);
        assert_eq!(probe(&authority, 4000.0), Some([0.5, 4000.0, -0.5]));
    }

    #[test]
    fn a_dimension_change_puts_the_feet_at_the_packet_position() {
        let mut authority = authority();
        let resolved = authority.commit_dimension_change(
            1,
            ChangeDimensionEvent {
                dimension: 1,
                position: [0.5, 200.0, -0.5],
                ..Default::default()
            },
        );
        let expected = [0.5, 200.0 + protocol::PLAYER_NETWORK_OFFSET, -0.5];
        assert_eq!(resolved.position, expected);
        assert_eq!(authority.resolved_server_position().position, expected);
    }

    #[test]
    fn staging_anchor_requires_surrounding_columns_and_accepts_known_empty_terrain() {
        let mut authority = authority();
        let anchor = [0.0, 4000.0, 0.0];
        authority
            .mark_chunk_loaded(ChunkKey {
                dimension: 1,
                x: 0,
                z: 0,
            })
            .unwrap();
        assert!(!authority.dimension_transfer_area_ready(anchor));
        for x in -1..=1 {
            for z in -1..=1 {
                if [x, z] != [1, 1] {
                    authority
                        .mark_chunk_loaded(ChunkKey { dimension: 1, x, z })
                        .unwrap();
                }
            }
        }
        assert!(!authority.dimension_transfer_area_ready(anchor));
        authority
            .mark_chunk_loaded(ChunkKey {
                dimension: 1,
                x: 1,
                z: 1,
            })
            .unwrap();
        assert!(authority.dimension_transfer_area_ready(anchor));
        assert!(!authority.dimension_transfer_area_ready([f32::NAN, 0.0, 0.0]));
    }

    #[test]
    fn request_mode_air_uses_loading_height_and_preserves_fractional_boundary_checks() {
        let mut authority = authority();
        for x in -1..=1 {
            for z in -1..=1 {
                authority
                    .mark_sub_chunk_loaded(SubChunkKey {
                        dimension: 1,
                        x,
                        y: 0,
                        z,
                    })
                    .unwrap();
            }
        }
        assert!(authority.dimension_transfer_area_ready([0.0, -0.5, 0.0]));
        assert!(!authority.dimension_transfer_area_ready([0.0, 4000.0, 0.0]));
        for x in -1..=1 {
            for z in -1..=1 {
                authority
                    .mark_sub_chunk_loaded(SubChunkKey {
                        dimension: 1,
                        x,
                        y: 1,
                        z,
                    })
                    .unwrap();
            }
        }
        assert!(authority.dimension_transfer_area_ready([0.0, 4000.0, 0.0]));
        assert!(!authority.dimension_transfer_area_ready([-0.5, 4000.0, 0.0]));
    }

    #[test]
    fn custom_loading_area_outside_height_accepts_authoritative_air_columns() {
        let mut authority = authority();
        let dimension = 1000;
        authority.apply_dimension_heights(&[DimensionHeightDiagnostic {
            name: Arc::from("test:raised"),
            dimension,
            minimum_y: 256,
            maximum_y: 512,
            generator: 1,
        }]);
        authority.reset_dimension(1, dimension);
        let anchor = [0.0, 4000.0, 0.0];
        assert!(!authority.dimension_transfer_area_ready(anchor));
        for x in -1..=1 {
            for z in -1..=1 {
                if [x, z] != [1, 1] {
                    authority
                        .mark_sub_chunk_loaded(SubChunkKey {
                            dimension,
                            x,
                            y: 16,
                            z,
                        })
                        .unwrap();
                }
            }
        }
        assert!(!authority.dimension_transfer_area_ready(anchor));
        authority
            .mark_sub_chunk_loaded(SubChunkKey {
                dimension,
                x: 1,
                y: 16,
                z: 1,
            })
            .unwrap();
        assert!(authority.dimension_transfer_area_ready(anchor));
    }
}

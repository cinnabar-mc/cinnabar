//! Blocks that turn with the player or the clicked face without needing support.

use assets::facts::{BlockFact, BlockProperty as P, PlacementRule as R};
use serde_json::{Map, Value};

use crate::placement_state::{PlacementInput, set_bit, set_value, valid_property, yaw_quadrant};

/// The `minecraft:cardinal_direction` values by quarter turn, starting at yaw zero.
const CARDINAL: [&str; 4] = ["south", "west", "north", "east"];

/// Resolves a turned state from the held one. `rod_behind` is the facing of an end rod against
/// the clicked side.
pub(crate) fn turned_states(
    fact: BlockFact,
    canonical: &str,
    input: PlacementInput,
    rod_behind: Option<u8>,
) -> Option<Map<String, Value>> {
    let mut states = serde_json::from_str(canonical).ok()?;
    match fact.placement {
        R::FacesPlayer | R::FacesSide => {
            let turn = if fact.placement == R::FacesPlayer {
                180.0
            } else {
                90.0
            };
            valid_property(fact, &states, P::MinecraftCardinalDirection)?;
            set_value(
                &mut states,
                P::MinecraftCardinalDirection.name(),
                Value::from(CARDINAL[yaw_quadrant(input.yaw - turn)?]),
            )?;
        }
        R::ClickedFace | R::EndRod => {
            let face = if fact.placement == R::EndRod {
                end_rod_facing(input.face, rod_behind)
            } else {
                input.face
            };
            valid_property(fact, &states, P::FacingDirection)?;
            set_value(&mut states, P::FacingDirection.name(), Value::from(face))?;
        }
        // Leaves a player places never decay.
        R::Leaves => set_bit(&mut states, P::PersistentBit.name(), true)?,
        _ => return None,
    }
    Some(states)
}

/// A rod against another one on the same axis points the other way. The four horizontal values
/// name the opposite side.
fn end_rod_facing(face: u8, behind: Option<u8>) -> u8 {
    match behind {
        Some(facing) if facing >> 1 == face >> 1 => facing ^ 1,
        _ if face >= 2 => face ^ 1,
        _ => face,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::block_fact;

    /// Resolves one state value of `name` for a click.
    fn turned(name: &str, state: &str, key: &str, face: u8, yaw: f32, rod: Option<u8>) -> Value {
        let input = PlacementInput {
            face,
            click_position: [0.5; 3],
            yaw,
            pitch: 0.0,
        };
        turned_states(block_fact(name), state, input, rod).unwrap()[key]["value"].clone()
    }

    #[test]
    fn chests_and_gates_face_the_player_and_anvils_stand_across() {
        let state = r#"{"minecraft:cardinal_direction":{"type":"string","value":"south"}}"#;
        for (yaw, player, side) in [
            (0.0, "north", "east"),
            (90.0, "east", "south"),
            (-180.0, "south", "west"),
            (-90.0, "west", "north"),
            (44.9, "north", "east"),
            (45.0, "east", "south"),
            (-45.0, "north", "east"),
            (-45.1, "west", "north"),
        ] {
            let of = |name| turned(name, state, "minecraft:cardinal_direction", 1, yaw, None);
            assert_eq!(of("minecraft:chest"), player, "{yaw}");
            assert_eq!(of("minecraft:furnace"), player, "{yaw}");
            assert_eq!(of("minecraft:anvil"), side, "{yaw}");
        }
        let gate = r#"{"in_wall_bit":{"type":"byte","value":0},"minecraft:cardinal_direction":{"type":"string","value":"south"},"open_bit":{"type":"byte","value":0}}"#;
        assert_eq!(
            turned(
                "minecraft:fence_gate",
                gate,
                "minecraft:cardinal_direction",
                1,
                0.0,
                None
            ),
            "north"
        );
    }

    #[test]
    fn rods_follow_the_clicked_face() {
        let end_rod = r#"{"facing_direction":{"type":"int","value":0}}"#;
        let lightning = r#"{"facing_direction":{"type":"int","value":0},"powered_bit":{"type":"byte","value":0}}"#;
        for face in 0..=5 {
            let facing = |name, state, rod| turned(name, state, "facing_direction", face, 0.0, rod);
            assert_eq!(
                facing("minecraft:lightning_rod", lightning, None),
                Value::from(face)
            );
            let lone = [0, 1, 3, 2, 5, 4][usize::from(face)];
            assert_eq!(
                facing("minecraft:end_rod", end_rod, None),
                Value::from(lone)
            );
            for behind in 0..=5_u8 {
                let expected = if behind / 2 == face / 2 {
                    behind ^ 1
                } else {
                    lone
                };
                assert_eq!(
                    facing("minecraft:end_rod", end_rod, Some(behind)),
                    Value::from(expected),
                    "face {face}, behind {behind}"
                );
            }
        }
    }

    #[test]
    fn placed_leaves_persist() {
        let state = r#"{"persistent_bit":{"type":"byte","value":0},"update_bit":{"type":"byte","value":0}}"#;
        assert_eq!(
            turned(
                "minecraft:oak_leaves",
                state,
                "persistent_bit",
                1,
                0.0,
                None
            ),
            1
        );
    }
}

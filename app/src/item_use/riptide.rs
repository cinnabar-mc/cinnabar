//! World observations used when pressing and releasing a trident.

/// Converts the first effective action facing to the protocol angles shared by input and launch.
pub(super) fn release_facing(
    aim: Option<bevy::prelude::Quat>,
    view: &client_presentation::local_player::LocalViewPose,
) -> gameplay::item_use::RiptideFacing {
    let (yaw, pitch, _) = aim
        .unwrap_or_else(|| view.rotation())
        .to_euler(bevy::prelude::EulerRot::YXZ);
    gameplay::item_use::RiptideFacing {
        rotation: [
            -pitch.to_degrees(),
            sim::wrap_degrees(180.0 - yaw.to_degrees()),
        ],
        assisted: aim.is_some(),
    }
}

/// The cell whose exposure to rain launches a riptide: the network position raised by the
/// whole body height, so a roof directly above the head does not cover the player.
fn exposed_cell(position: [f32; 3], body_height: f32) -> [f32; 3] {
    let [x, y, z] = position;
    [x, y + body_height, z].map(f32::floor)
}

/// Whether rain reaches the player for a riptide launch, using the loaded weather column.
/// `position` is the network position.
pub(super) fn in_rain(
    stream: &chunk_pipeline::WorldStream,
    position: [f32; 3],
    body_height: f32,
    rain: f32,
) -> bool {
    if rain <= 0.2 || !rain.is_finite() || stream.current_dimension() != 0 {
        return false;
    }
    let point = exposed_cell(position, body_height);
    let x = point[0] as i32;
    let z = point[2] as i32;
    let Some(top) = stream.top_non_air_block_y(x, z) else {
        return false;
    };
    if point[1] < top.saturating_add(1) as f32 {
        return false;
    }
    let Some(biome) = stream
        .camera_biome_id(point)
        .and_then(|id| stream.authority().resolved_biome_tints().biome(id))
    else {
        return false;
    };
    world::weather::classify_precipitation(biome.temperature, biome.downfall, point[1] as i32)
        == world::weather::Precipitation::Rain
}

#[cfg(test)]
mod tests {
    use super::exposed_cell;

    /// Feet at 64 leave the head just under a roof at 66, which rain still passes.
    #[test]
    fn a_roof_on_the_head_leaves_a_riptide_in_the_rain() {
        let feet = 64.0;
        let position = [8.5, feet + protocol::PLAYER_NETWORK_OFFSET, -3.5];
        assert_eq!(exposed_cell(position, 1.8), [8.0, 67.0, -4.0]);
        assert_eq!(exposed_cell(position, 0.6), [8.0, 66.0, -4.0]);
    }
}

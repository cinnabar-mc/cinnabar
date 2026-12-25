//! Named scenes that stage server actors and HUD activity before flying their own route.

use super::Route;
use developer_control::protocol::Condition;
use serde::{Deserialize, Serialize};

/// Blocks from the parked player to the farthest staged one, but not from the world spawn, so
/// readiness also proves the teleport arrived.
pub(super) const READY_RADIUS: f32 = 40.;

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum Scene {
    /// A crowded PvP arena with armor, health, a sidebar, an action bar and a kill feed.
    FfaCrowd,
}

/// What a scene stages. The local server's tests read the same file to check the ground under it.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Stage {
    pub(super) players: u32,
    pub(super) center: [f32; 3], // feet position the crowd surrounds
    pub(super) park: [f32; 3],   // dry feet position of the local player
    pub(super) route: Route,
}

impl Scene {
    /// Names the scenario in reports.
    pub(super) fn name(self) -> &'static str {
        match self {
            Self::FfaCrowd => "ffa_crowd",
        }
    }

    /// Decodes the staging data built into the runner.
    pub(super) fn stage(self) -> Result<Stage, String> {
        let data = match self {
            Self::FfaCrowd => include_str!("ffa_crowd.json"),
        };
        serde_json::from_str(data).map_err(|e| format!("{}: {e}", self.name()))
    }
}

impl Stage {
    /// Chat lines that stage the scene, in the order to send them.
    pub(super) fn commands(&self) -> [String; 3] {
        let ([px, py, pz], [cx, cy, cz]) = (self.park, self.center);
        [
            format!("/tp {px} {py} {pz}"),
            "/hudfixture".into(),
            format!("/actorburst {} ffa at {cx} {cy} {cz}", self.players),
        ]
    }

    /// Met once the last player has spawned within reach of the parked one.
    pub(super) fn ready(&self) -> Condition {
        Condition::Entity {
            matches: format!("Fixture {:03}", self.players),
            radius: Some(READY_RADIUS),
        }
    }
}

/// Local server options. Staged scenes use adventure mode, since creative hides the status rows.
pub(super) fn server_args(scene: Option<Scene>) -> Vec<String> {
    let mode = if scene.is_some() {
        "adventure"
    } else {
        "creative"
    };
    let mut args = [
        "-terrain-fixture",
        "-game-mode",
        mode,
        "-difficulty",
        "peaceful",
    ]
    .map(String::from)
    .to_vec();
    if scene.is_some() {
        args.push("-actor-burst".into());
    }
    args
}

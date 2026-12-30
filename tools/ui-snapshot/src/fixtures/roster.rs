//! Anonymous player rosters with badges and original head artwork.

use super::Fixture;
use render_model::actor::skin_portrait::PendingPortrait;
use std::sync::Arc;
use ui_screens::player_list::{Badge, RosterRow};

/// Shows each badge once, one of them beside an unbadged player of the same name.
pub(super) fn badges(visible: bool) -> Fixture {
    Fixture::TabList(
        [
            ("Alex", Some(Badge::Gem)),
            ("Alex", None),
            ("Riley", visible.then_some(Badge::Unverified)),
            ("Steve", visible.then_some(Badge::Contributor)),
            ("Zoe", None),
        ]
        .map(|(name, badge)| RosterRow {
            name: Arc::from(name),
            badge,
            annotation: None,
            portrait: None,
        })
        .into(),
        "",
    )
}

/// A head whose worker has finished with `skin`.
fn drawn(skin: render_api::StandardSkin) -> Option<PendingPortrait> {
    let portrait = PendingPortrait::default();
    portrait.finish(&skin);
    Some(portrait)
}

/// The roster and HUD share the same eyes and hat on a face of the requested colour.
pub(super) fn head_skin(face: [u8; 4]) -> render_api::StandardSkin {
    let side = assets::starter_skins::STARTER_SKIN_SIDE;
    let mut pixels = vec![0; (side * side * 4) as usize];
    for y in 8..16 {
        for x in 8..16 {
            let color = if (y == 11 || y == 12) && (x == 9 || x == 10 || x == 13 || x == 14) {
                [240, 240, 255, 255]
            } else {
                face
            };
            let offset = ((y * side + x) * 4) as usize;
            pixels[offset..offset + 4].copy_from_slice(&color);
            if y < 10 {
                let hat = ((y * side + x + 32) * 4) as usize;
                pixels[hat..hat + 4].copy_from_slice(&[35, 60, 110, 255]);
            }
        }
    }
    render_api::StandardSkin {
        width: side,
        height: side,
        rgba8: pixels.into(),
        cape: None,
        geometry: None,
    }
}

/// Distinct original head texels alongside missing and invalid skins that must show Steve.
pub(super) fn heads() -> Fixture {
    let Fixture::TabList(mut rows, _) = badges(true) else {
        unreachable!()
    };
    for (index, row) in rows
        .iter_mut()
        .enumerate()
        .filter(|(i, _)| matches!(i, 0 | 2))
    {
        let face = if index == 0 {
            [60, 155, 100, 255]
        } else {
            [110, 80, 180, 255]
        };
        row.portrait = drawn(head_skin(face));
    }
    rows.last_mut().unwrap().portrait = drawn(render_api::StandardSkin {
        width: 1,
        height: 1,
        rgba8: vec![0; 4].into(),
        cape: None,
        geometry: None,
    });
    Fixture::TabList(rows, "Example World")
}

/// Exercises every roster column at the maximum list size and a larger GUI scale.
pub(super) fn head_columns() -> Fixture {
    let Fixture::TabList(rows, _) = heads() else {
        unreachable!()
    };
    Fixture::TabList(
        (0..80)
            .map(|index| {
                let mut row = rows[index % rows.len()].clone();
                row.name = format!("Player{index:02}").into();
                row
            })
            .collect(),
        "A long example world name that must stay inside the roster panel",
    )
}

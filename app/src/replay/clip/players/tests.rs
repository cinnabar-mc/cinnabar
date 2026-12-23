use super::*;
use crate::replay::clip::Clip;
use std::time::Duration;

fn skin(side: u32, shade: u8) -> StandardSkin {
    StandardSkin {
        width: side,
        height: side,
        rgba8: vec![shade; (side * side * 4) as usize].into(),
        cape: None,
        geometry: None,
    }
}

fn dressed(skin: StandardSkin) -> Arc<Look> {
    let item = RecordedItem {
        identifier: "minecraft:diamond_chestplate".into(),
        metadata: 3,
        enchanted: true,
        dye_rgb: Some(0x12_34_56),
        trim: Some(render_api::ItemTrim {
            material: "minecraft:gold".into(),
            pattern: "minecraft:coast".into(),
        }),
        block_runtime_id: 17,
    };
    Arc::new(Look {
        skin: Some(Arc::new(skin)),
        equipment: [Some(item), None, None, None, None, None],
    })
}

fn frame(player: u32, look: &Arc<Look>) -> PlayerFrame {
    PlayerFrame {
        player,
        look: Arc::clone(look),
        motion: Motion {
            position: [player as f32, 4.0, -2.0],
            pitch: -30.0,
            yaw: 179.0,
            head_yaw: -179.0,
            scale: 0.5,
            swing: 0.25,
            flags: RECORDED_FLAG_MASK,
            on_ground: true,
        },
    }
}

fn sample(ms: u64, players: Vec<PlayerFrame>) -> Sample {
    Sample {
        eyes: Some(0),
        players,
        ..crate::replay::tests::sample(ms, 0.0)
    }
}

fn section(samples: &[Sample]) -> Vec<u8> {
    let mut bytes = Vec::new();
    write(samples, &mut bytes).unwrap();
    bytes
}

fn reopen(bytes: &[u8]) -> io::Result<Vec<PlayerFrame>> {
    let mut samples = [sample(0, Vec::new())];
    read(&mut samples, &mut &*bytes)?;
    let [sample] = samples;
    Ok(sample.players)
}

#[test]
fn players_keep_their_looks_and_poses_and_share_one_copy_of_each_look() {
    let mut fancy = skin(128, 9);
    fancy.cape = Some(CapeImage {
        width: 64,
        height: 32,
        rgba8: vec![5; 64 * 32 * 4].into(),
    });
    fancy.geometry = Some(Arc::new(SkinGeometrySource {
        resource_patch: r#"{"geometry":{"default":"geometry.recorded.0"}}"#.into(),
        geometry_data: "{}".into(),
        animations: Arc::from([SkinAnimation {
            kind: SkinAnimationKind::Body128,
            width: 2,
            height: 4,
            rgba8: vec![1; 32].into(),
            frames: 2,
            blinking: true,
        }]),
    }));
    let look = dressed(fancy);
    let clip = Clip {
        carrier: [0; 32],
        sky_ticks: 0,
        weather: [0.0; 2],
        samples: vec![
            sample(0, vec![frame(0, &look), frame(7, &look)]),
            sample(50, vec![frame(7, &look)]),
        ],
        sections: Default::default(),
    };
    let directory = tempfile::tempdir().unwrap();
    let reopened = Clip::open(&clip.save(directory.path()).unwrap()).unwrap();
    assert_eq!(reopened.eyes_at(Duration::ZERO), Some(0));
    for (at, expected) in clip.samples.iter().zip(&reopened.samples) {
        assert_eq!(at.players.len(), expected.players.len());
        for (saved, opened) in at.players.iter().zip(&expected.players) {
            assert_eq!(saved.player, opened.player);
            assert_eq!(saved.motion, opened.motion);
            assert_eq!(saved.look, opened.look);
        }
    }
    let [first, second] = [0, 1].map(|index| reopened.samples[index].players.last().unwrap());
    assert!(Arc::ptr_eq(&first.look, &second.look));
}

#[test]
fn damaged_player_data_is_rejected() {
    let look = dressed(skin(64, 1));
    let players = |change: fn(&mut PlayerFrame)| {
        let mut frame = frame(1, &look);
        change(&mut frame);
        section(&[sample(0, vec![frame])])
    };
    assert_eq!(reopen(&players(|_| {})).unwrap().len(), 1);
    for (name, bytes) in [
        ("number", players(|frame| frame.player = MAX_PLAYERS as u32)),
        ("position", players(|frame| frame.motion.position[1] = 1e9)),
        ("angle", players(|frame| frame.motion.yaw = f32::NAN)),
        ("scale", players(|frame| frame.motion.scale = -1.0)),
        ("swing", players(|frame| frame.motion.swing = 1.0)),
        ("flags", players(|frame| frame.motion.flags = u16::MAX)),
        (
            "duplicate",
            section(&[sample(0, vec![frame(1, &look), frame(1, &look)])]),
        ),
        (
            "crowd",
            section(&[sample(
                0,
                (0..=MAX_PLAYERS_PER_SAMPLE as u32)
                    .map(|number| frame(number, &look))
                    .collect(),
            )]),
        ),
        ("skin count", u32::MAX.to_le_bytes().to_vec()),
    ] {
        let error = reopen(&bytes).err().unwrap_or_else(|| panic!("{name}"));
        assert_eq!(error.kind(), io::ErrorKind::InvalidData, "{name}");
    }
    let whole = players(|_| {});
    for length in (0..whole.len()).step_by(97) {
        assert!(reopen(&whole[..length]).is_err(), "cut at {length}");
    }
}

#[test]
fn a_skin_the_renderer_cannot_take_is_rejected_before_its_data_is_read() {
    let side = MAX_STANDARD_SKIN_SIDE * 2;
    let text = MAX_SKIN_GEOMETRY_SOURCE_BYTES as u32;
    let layers = MAX_SKIN_ANIMATION_LAYERS as u32;
    let with_model = [64, 64, 0, 0, 1];
    for (name, skin, model) in [
        ("odd size", [65, 64, 0, 0, 0], &[][..]),
        ("large size", [side, side, 0, 0, 0], &[]),
        ("cape size", [64, 64, 65, 32, 0], &[]),
        ("model text", with_model, &[text, 1, 0]),
        ("animations", with_model, &[0, 0, layers + 1]),
        ("frames", with_model, &[0, 0, 1, 0, 2, 2, 3, 0]),
        ("empty animation", with_model, &[0, 0, 1, 0, 0, 2, 1, 0]),
    ] {
        let mut bytes = Vec::new();
        write_words(&mut bytes, [1].into_iter().chain(skin)).unwrap();
        if !model.is_empty() {
            bytes.extend([0; 64 * 64 * 4]);
            write_words(&mut bytes, model.iter().copied()).unwrap();
        }
        let error = reopen(&bytes).err().unwrap();
        assert_eq!(error.kind(), io::ErrorKind::InvalidData, "{name}");
    }
}

#[test]
fn skins_past_the_clip_budget_fall_back_to_the_default_instead_of_growing_the_file() {
    let side = MAX_STANDARD_SKIN_SIDE;
    let fitting = MAX_SKIN_BYTES / (side * side * 4) as usize;
    let looks: Vec<_> = (0..=fitting as u32)
        .map(|shade| dressed(skin(side, shade as u8)))
        .collect();
    let samples: Vec<_> = looks
        .iter()
        .enumerate()
        .map(|(index, look)| sample(index as u64 * 50, vec![frame(1, look)]))
        .collect();
    let bytes = section(&samples);
    assert!(bytes.len() < MAX_SKIN_BYTES + 1024 * 1024);
    let mut reopened: Vec<_> = (0..samples.len() as u64)
        .map(|index| sample(index * 50, Vec::new()))
        .collect();
    read(&mut reopened, &mut bytes.as_slice()).unwrap();
    let skins = reopened
        .iter()
        .filter(|sample| sample.players[0].look.skin.is_some())
        .count();
    assert_eq!(skins, fitting);
}

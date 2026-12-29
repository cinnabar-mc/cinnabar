use super::{super::tests::playback, *};
use bevy::{
    input::touch::{TouchInput, TouchPhase, touch_screen_input_system},
    prelude::{App, Entity, IntoScheduleConfigs, Messages, PreUpdate, Update},
};
use launcher::{menu::settings_options::SettingId, replays::Camera};
use ui::UiRect;

const PLAY: [f32; 4] = [10.0, 80.0, 30.0, 100.0];
const RAIL: [f32; 4] = [0.0, 50.0, 100.0, 60.0];

fn bounds([left, top, right, bottom]: [f32; 4]) -> UiRect {
    UiRect::new(
        UiPoint::new(left, top).unwrap(),
        UiPoint::new(right, bottom).unwrap(),
    )
    .unwrap()
}

fn areas() -> ReplayEditorPaint {
    ReplayEditorPaint {
        hits: vec![
            (EditorAction::Drag(Track::Timeline).into(), bounds(RAIL)),
            (EditorAction::TogglePlay.into(), bounds(PLAY)),
        ],
        tracks: vec![(Track::Timeline, bounds(RAIL))],
        panels: vec![bounds([0.0, 40.0, 100.0, 120.0])],
    }
}

#[test]
fn presses_reach_controls_before_panels_and_panels_before_the_scene() {
    let areas = areas();
    let press = |x, y| press_at(Some(&areas), Vec2::new(x, y));
    assert!(matches!(
        press(20.0, 90.0),
        Press::Control(EditorAction::TogglePlay)
    ));
    assert!(matches!(press(50.0, 55.0), Press::Track(Track::Timeline)));
    assert!(matches!(press(50.0, 110.0), Press::Panel));
    assert!(matches!(press(50.0, 10.0), Press::Scene { .. }));
}

#[test]
fn scrubbing_pauses_and_lands_on_a_nearby_keyframe() {
    let mut playback = playback();
    let key = playback.at;
    playback.camera = Camera::Path;
    playback.add_keyframe(Pose::of(&Transform::IDENTITY, &Projection::default()));
    playback.playing = true;
    playback.drag(Track::Timeline, 0.55, 100.0);
    assert_eq!(playback.at, key);
    assert!(!playback.playing);
    playback.drag(Track::Timeline, 0.75, 100.0);
    assert_eq!(playback.at, Duration::from_millis(750));
}

#[test]
fn the_time_track_stays_within_one_day() {
    let mut playback = playback();
    playback.drag(Track::TimeOfDay, 1.0, 100.0);
    assert_eq!(playback.sky_ticks, world::TICKS_PER_DAY - 1);
}

struct Editing {
    app: App,
    window: Entity,
}

impl Editing {
    fn new() -> Self {
        Self::with(SettingsOptions::default())
    }

    fn with(settings: SettingsOptions) -> Self {
        let mut app = App::new();
        let font = ui_engine::test_support::fixture_font();
        app.insert_resource(playback())
            .insert_resource(Overlay::new(
                StandalonePainter::new(font, None, None, ui::GuiScaleModifier::default()).unwrap(),
                settings.into(),
            ))
            .init_resource::<ButtonInput<MouseButton>>()
            .init_resource::<Touches>()
            .add_message::<TouchInput>()
            .init_resource::<Time<Real>>()
            .init_resource::<UiRenderSceneResource>()
            .init_resource::<UiRenderStatsResource>()
            .add_systems(PreUpdate, touch_screen_input_system)
            .add_systems(Update, (input, paint).chain());
        app.world_mut()
            .spawn((ReplayCamera, Transform::default(), Projection::default()));
        let window = app
            .world_mut()
            .spawn((Window::default(), PrimaryWindow))
            .id();
        app.update();
        Self { app, window }
    }

    fn pointer(&mut self, at: Vec2, down: bool) {
        let mut window = self.app.world_mut().get_mut::<Window>(self.window).unwrap();
        window.set_cursor_position(Some(at));
        let mut mouse = self
            .app
            .world_mut()
            .resource_mut::<ButtonInput<MouseButton>>();
        mouse.clear();
        if down {
            mouse.press(MouseButton::Left);
        } else {
            mouse.release(MouseButton::Left);
        }
        self.app.update();
    }

    /// Delivers one finger's events within a single frame.
    fn touch(&mut self, events: &[(TouchPhase, Vec2)]) {
        self.finger(1, events);
    }

    fn finger(&mut self, id: u64, events: &[(TouchPhase, Vec2)]) {
        let window = self.window;
        for (phase, position) in events.iter().copied() {
            self.app.world_mut().write_message(TouchInput {
                phase,
                position,
                window,
                force: None,
                id,
            });
        }
        self.app.update();
    }

    fn closed(&self) -> bool {
        !self.app.world().resource::<Messages<AppExit>>().is_empty()
    }

    fn control(&self, action: EditorAction) -> Vec2 {
        let areas = self.app.world().resource::<Overlay>().areas.as_ref();
        let (_, bounds) = areas
            .unwrap()
            .hits
            .iter()
            .find(|(found, _)| *found == action.into())
            .unwrap();
        Vec2::new(
            (bounds.min().x() + bounds.max().x()) * 0.5,
            (bounds.min().y() + bounds.max().y()) * 0.5,
        )
    }

    /// Places a pointer along the timeline's rail.
    fn timeline(&self) -> impl Fn(f32) -> Vec2 + use<> {
        let areas = self.app.world().resource::<Overlay>().areas.as_ref();
        let (_, rail) = areas
            .unwrap()
            .tracks
            .iter()
            .find(|(track, _)| *track == Track::Timeline)
            .unwrap();
        let (left, width, y) = (rail.min().x(), rail.width(), rail.min().y() + 1.0);
        move |fraction| Vec2::new(left + width * fraction, y)
    }

    fn assert_playhead(&mut self, expected: f32) {
        let playback = self.playback();
        let fraction = playback.at.as_secs_f32() / playback.clip.duration().as_secs_f32();
        assert!(
            (fraction - expected).abs() < 0.01,
            "{fraction} is not {expected}"
        );
    }

    fn playback(&mut self) -> &mut Playback {
        self.app.world_mut().resource_mut::<Playback>().into_inner()
    }

    fn drawn(&self) -> usize {
        let scene = self.app.world().resource::<UiRenderSceneResource>();
        scene.0.input.as_ref().unwrap().batches.len()
    }
}

#[test]
fn releasing_a_control_presses_it_and_sliding_away_does_not() {
    let mut editing = Editing::new();
    let play = editing.control(EditorAction::TogglePlay);
    editing.pointer(play, true);
    editing.pointer(Vec2::new(play.x, 4.0), true);
    editing.pointer(Vec2::new(play.x, 4.0), false);
    assert!(!editing.playback().playing);
    editing.pointer(play, true);
    assert!(!editing.playback().playing);
    editing.pointer(play, false);
    assert!(editing.playback().playing);
}

#[test]
fn only_a_lift_on_close_leaves_the_editor() {
    use TouchPhase::{Canceled, Ended, Moved, Started};
    let away = Vec2::new(640.0, 300.0);
    let mut editing = Editing::new();
    let close = editing.control(EditorAction::Close);
    for end in [
        &[(Canceled, close)][..],
        &[(Ended, away)],
        &[(Moved, away), (Ended, away)],
    ] {
        editing.touch(&[(Started, close)]);
        editing.touch(end);
        assert!(!editing.closed(), "{end:?}");
    }
    editing.pointer(close, true);
    editing.pointer(away, false);
    assert!(!editing.closed());

    editing.touch(&[(Started, close)]);
    editing.touch(&[(Ended, close)]);
    assert!(editing.closed());
}

#[test]
fn dragging_the_scene_turns_only_the_free_camera() {
    let mut editing = Editing::new();
    let centre = Vec2::new(640.0, 300.0);
    for (camera, turns) in [(Camera::Recorded, false), (Camera::Free, true)] {
        editing.playback().camera = camera;
        editing.pointer(centre, true);
        editing.pointer(centre + Vec2::new(50.0, 0.0), false);
        let world = editing.app.world_mut();
        let camera = world
            .query_filtered::<&Transform, With<ReplayCamera>>()
            .single(world)
            .unwrap();
        assert_eq!(*camera != Transform::default(), turns);
    }
}

#[test]
fn a_track_follows_the_pointer_to_where_it_is_released() {
    let mut editing = Editing::new();
    let at = editing.timeline();
    editing.pointer(at(0.25), true);
    editing.pointer(at(0.75), false);
    editing.assert_playhead(0.75);
}

#[test]
fn extra_large_interface_text_enlarges_the_editor() {
    let width = |extra_large| {
        let mut settings = SettingsOptions::default();
        settings.set(
            SettingId::GuiAccessibilityScaling.index(),
            i32::from(extra_large),
        );
        let editing = Editing::with(settings);
        let areas = editing.app.world().resource::<Overlay>().areas.as_ref();
        let (_, close) = areas
            .unwrap()
            .hits
            .iter()
            .find(|(action, _)| *action == EditorAction::Close.into())
            .unwrap();
        close.width()
    };
    assert!(width(true) > width(false));
}

#[test]
fn a_drag_keeps_following_the_finger_that_started_it() {
    use TouchPhase::{Ended, Moved, Started};
    let mut editing = Editing::new();
    let at = editing.timeline();
    editing.finger(1, &[(Started, at(0.25))]);
    for other in 2..8 {
        editing.finger(other, &[(Started, at(0.9))]);
        editing.assert_playhead(0.25);
    }
    editing.finger(2, &[(Ended, at(0.9))]);
    editing.assert_playhead(0.25);
    editing.finger(1, &[(Moved, at(0.6))]);
    editing.assert_playhead(0.6);
    editing.finger(1, &[(Ended, at(0.6))]);
    editing.app.update();
    editing.assert_playhead(0.6);
}

#[test]
fn hidden_and_exporting_interfaces_leave_nothing_over_the_scene() {
    let mut editing = Editing::new();
    assert!(editing.drawn() > 0);
    editing.playback().interface_hidden = true;
    editing.app.update();
    assert_eq!(editing.drawn(), 0);

    let scene = Vec2::new(640.0, 300.0);
    editing.touch(&[(TouchPhase::Started, scene)]);
    editing.touch(&[(TouchPhase::Canceled, scene)]);
    assert!(editing.playback().interface_hidden);
    editing.touch(&[(TouchPhase::Started, scene), (TouchPhase::Ended, scene)]);
    assert!(!editing.playback().interface_hidden);
    assert!(editing.drawn() > 0);

    let window = editing.window;
    let world = editing.app.world_mut();
    let mut window = world.get_mut::<Window>(window).unwrap();
    window.resolution.set_physical_resolution(0, 0);
    editing.playback().exporting = true;
    editing.app.update();
    assert_eq!(editing.drawn(), 0);
}

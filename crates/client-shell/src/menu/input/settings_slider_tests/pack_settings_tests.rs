//! Drives manifest controls through the painted global resources card.
use super::*;
use launcher::{global_resources::Action, menu::settings_sections::SettingSection};
use resource_pack::{ActivePack, InstalledPack, PackSetting, SettingControl, SettingEdit};
use std::sync::Arc;

/// Opens the resource pack without a variant picker.
fn pack_controls() -> (App, Entity) {
    let (mut app, window, ..) = accessibility_fixture();
    {
        let mut menu = app.world_mut().resource_mut::<MenuRuntime>();
        menu.activate(MenuAction::SettingsSection(
            SettingSection::GlobalTexturePack.definition().index,
        ));
        let snapshot = Arc::make_mut(&mut menu.content.global_resources);
        let id = "11111111-1111-4111-8111-111111111111".parse().unwrap();
        snapshot.active.push(InstalledPack {
            id,
            name: "Motion".into(),
            description: String::new(),
            version: [1, 0, 0],
            min_engine_version: None,
            revision: 0,
            subpacks: vec![],
        });
        snapshot.selection.push(ActivePack {
            id,
            revision: 0,
            subpack: String::new(),
            settings: Default::default(),
        });
        snapshot.definitions.insert(
            (id.to_string(), 0),
            Arc::from([
                PackSetting::new(
                    "Speed",
                    "speed",
                    SettingControl::Slider {
                        min: 1.0,
                        max: 5.0,
                        step: 0.5,
                        value: 2.0,
                    },
                ),
                PackSetting::new("Sway", "sway", SettingControl::Toggle { value: true }),
            ]),
        );
        snapshot.details_expanded = Some((true, 0));
    }
    app.world_mut()
        .resource_mut::<UiPresentationResource>()
        .set_gui_scale_preference(Some(2));
    build(&mut app);
    app.update();
    (app, window)
}

#[test]
fn pack_settings_diagonal_slider_drag_keeps_the_finger_on_a_scrollable_page() {
    let (mut app, window) = pack_controls();
    {
        let mut menu = app.world_mut().resource_mut::<MenuRuntime>();
        let snapshot = Arc::make_mut(&mut menu.content.global_resources);
        let rows = snapshot.definitions.values_mut().next().unwrap();
        let mut longer = rows.to_vec();
        longer.extend(vec![
            PackSetting::new("Movement", "", SettingControl::Label);
            32
        ]);
        *rows = longer.into();
    }
    build(&mut app);
    let edit = |change| Action::Edit(0, 0, change);
    let presentation = app.world().resource::<UiPresentationResource>();
    let rail = presentation
        .menu_action_bounds(MenuAction::GlobalResources(edit(SettingEdit::Step(0))))
        .unwrap();
    let start = Vec2::new(
        rail.min().x() + rail.width() * 0.5,
        rail.min().y() + rail.height() * 0.5,
    );
    let point = UiPoint::new(start.x, start.y).unwrap();
    let extent = presentation.menu_scroll_extent(point).unwrap();
    assert!(extent.1 > 0.0);
    let end = Vec2::new(rail.max().x(), start.y - 40.0);
    touch(&mut app, window, start, TouchPhase::Started);
    touch(&mut app, window, end, TouchPhase::Moved);
    touch(&mut app, window, end, TouchPhase::Ended);
    let actions = &app
        .world()
        .resource::<MenuRuntime>()
        .content
        .global_resource_actions;
    assert_eq!(actions.last(), Some(&edit(SettingEdit::slide(5.0))));
    assert_eq!(
        app.world()
            .resource::<UiPresentationResource>()
            .menu_scroll_extent(point),
        Some(extent)
    );
}

#[test]
fn pack_settings_mouse_touch_and_keyboard_change_the_painted_controls() {
    let (mut app, window) = pack_controls();
    let slider = |edit| Action::Edit(0, 0, edit);
    let action = MenuAction::GlobalResources(slider(SettingEdit::Step(0)));
    let toggle = Action::Edit(0, 1, SettingEdit::Toggle);
    let presentation = app.world().resource::<UiPresentationResource>();
    let rail = presentation.menu_action_bounds(action).unwrap();
    let button = presentation
        .menu_action_bounds(MenuAction::GlobalResources(toggle))
        .unwrap();
    let middle = Vec2::new(
        rail.min().x() + rail.width() * 0.5,
        rail.min().y() + rail.height() * 0.5,
    );
    let end = Vec2::new(rail.max().x() + 15.0, middle.y);
    let tap = Vec2::new(
        button.min().x() + button.width() * 0.5,
        button.min().y() + button.height() * 0.5,
    );
    let take = |app: &mut App| {
        std::mem::take(
            &mut app
                .world_mut()
                .resource_mut::<MenuRuntime>()
                .content
                .global_resource_actions,
        )
    };
    mouse(&mut app, window, middle, Some(ButtonState::Pressed));
    mouse(&mut app, window, end, None);
    mouse(&mut app, window, end, Some(ButtonState::Released));
    assert_eq!(
        take(&mut app),
        [
            slider(SettingEdit::slide(3.0)),
            slider(SettingEdit::slide(5.0))
        ]
    );
    touch(&mut app, window, middle, TouchPhase::Started);
    touch(
        &mut app,
        window,
        Vec2::new(rail.min().x() - 15.0, middle.y),
        TouchPhase::Moved,
    );
    touch(
        &mut app,
        window,
        Vec2::new(rail.min().x() - 15.0, middle.y),
        TouchPhase::Ended,
    );
    assert_eq!(
        take(&mut app).last(),
        Some(&slider(SettingEdit::slide(1.0)))
    );
    touch(&mut app, window, tap, TouchPhase::Started);
    touch(&mut app, window, tap, TouchPhase::Ended);
    assert_eq!(take(&mut app), [toggle]);
    app.world_mut()
        .resource_mut::<MenuRuntime>()
        .focus_pointer(action);
    key(&mut app, window, KeyCode::ArrowRight);
    assert_eq!(take(&mut app), [slider(SettingEdit::Step(1))]);
}

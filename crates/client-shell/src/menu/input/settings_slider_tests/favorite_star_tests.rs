use super::*;

#[test]
fn favorite_star_reveal_preserves_the_first_touch_on_a_toggle() {
    let (mut app, window, option, value, row) = accessibility_fixture();
    let star = MenuAction::SettingsFavorite(option);
    app.world_mut().resource_mut::<MenuRuntime>().nav.input_mode = MenuInputMode::Touch;
    build(&mut app);
    let slot = app
        .world()
        .resource::<UiPresentationResource>()
        .menu_action_bounds(star)
        .unwrap();
    let at = Vec2::new(
        (slot.min().x() + slot.max().x()) * 0.5,
        (slot.min().y() + slot.max().y()) * 0.5,
    );
    assert!(row.contains(UiPoint::new(at.x, at.y).unwrap()));
    app.world_mut().resource_mut::<MenuRuntime>().nav.input_mode = MenuInputMode::Mouse;
    build(&mut app);
    assert!(
        app.world()
            .resource::<UiPresentationResource>()
            .menu_action_bounds(star)
            .is_none()
    );
    touch(&mut app, window, at, TouchPhase::Started);
    build(&mut app);
    touch(&mut app, window, at, TouchPhase::Ended);
    let menu = app.world().resource::<MenuRuntime>();
    assert_eq!(menu.preferences.settings_options.value(option), 1 - value);
    assert!(!menu.preferences.settings_options.favorite(option));
    build(&mut app);
    touch(&mut app, window, at, TouchPhase::Started);
    build(&mut app);
    touch(&mut app, window, at, TouchPhase::Ended);
    let menu = app.world().resource::<MenuRuntime>();
    assert!(menu.preferences.settings_options.favorite(option));
    assert_eq!(menu.preferences.settings_options.value(option), 1 - value);
}

#[test]
fn stationary_mouse_outline_follows_wheel_frame() {
    let (mut app, window, id, _, row) = accessibility_fixture();
    app.add_message::<MouseWheel>();
    let at = Vec2::new(row.min().x() + 10.0, row.max().y() - 2.0);
    mouse(&mut app, window, at, None);
    build(&mut app);
    let star = MenuAction::SettingsFavorite(id);
    assert!(
        app.world()
            .resource::<UiPresentationResource>()
            .menu_action_bounds(star)
            .is_some()
    );
    app.world_mut().write_message(MouseWheel {
        phase: TouchPhase::Moved,
        unit: MouseScrollUnit::Pixel,
        x: 0.0,
        y: -32.0,
        window,
    });
    app.update();
    build(&mut app);
    let presentation = app.world().resource::<UiPresentationResource>();
    let (targets, _) = presentation.settings_focus_geometry();
    let actual = targets
        .iter()
        .find_map(|t| match t.action {
            MenuAction::SettingsFavorite(option)
                if t.bounds.min().y() <= at.y && at.y < t.bounds.max().y() =>
            {
                Some(option)
            }
            _ => None,
        })
        .unwrap();
    assert_ne!(actual, id);
    let old_visible = presentation.menu_action_bounds(star).is_some();
    let new_visible = presentation
        .menu_action_bounds(MenuAction::SettingsFavorite(actual))
        .is_some();
    assert_eq!(
        (old_visible, new_visible),
        (false, true),
        "wheel moved pointer from {id:?} to {actual:?}"
    );
}

#[test]
fn favorite_star_hover_tracks_the_row_inside_window_insets() {
    let (mut app, window, option, value, _) = accessibility_fixture();
    app.world_mut()
        .resource_mut::<UiPresentationResource>()
        .set_safe_area(ui::SafeArea::new(20.0, 40.0, 0.0, 0.0).unwrap());
    build(&mut app);
    let row = app
        .world()
        .resource::<UiPresentationResource>()
        .menu_action_bounds(MenuAction::SettingsOption(option.index() as u16, 1 - value))
        .unwrap();
    let at = Vec2::new(row.min().x() + 10.0, row.max().y() - 2.0);
    mouse(&mut app, window, at, None);
    build(&mut app);
    assert!(
        app.world()
            .resource::<UiPresentationResource>()
            .menu_action_bounds(MenuAction::SettingsFavorite(option))
            .is_some()
    );
}

#[test]
fn favorite_star_hover_reuses_the_menu_within_one_row() {
    let (mut app, window, _, _, row) = accessibility_fixture();
    let at = Vec2::new(row.min().x() + 10.0, row.min().y() + 10.0);
    mouse(&mut app, window, at, None);
    build(&mut app);
    mouse(&mut app, window, at + Vec2::X, None);
    let view = app.world().resource::<MenuRuntime>().view();
    assert!(
        !app.world_mut()
            .resource_mut::<UiPresentationResource>()
            .set_menu_view(Some(view))
    );
}

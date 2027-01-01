//! Fixture setup for app tests that exercise the real session controller.
use super::MenuRuntime;

/// Prevents catalog workers from starting in an isolated session fixture.
pub fn suppress_catalog(menu: &mut MenuRuntime) {
    menu.catalog.catalog_started = true;
}

/// Points a fixture at a missing core without changing its user directories.
pub fn use_missing_core(menu: &mut MenuRuntime) {
    menu.layout.core_executable = menu.layout.user_data_root.join("missing-test-core");
}

/// Publishes a controlled external join stage for teardown fixtures.
pub fn set_join_stage(menu: &mut MenuRuntime, stage: launcher::menu::view::JoinStage) {
    menu.catalog.feeds.join =
        launcher::menu::view::JoinProgress::new(launcher::menu::view::JoinKind::External);
    menu.catalog.feeds.join.observe(Some(stage));
}

/// Queues cancellation without changing the retained connecting screen.
pub fn request_disconnect(menu: &mut MenuRuntime) {
    menu.play.intents.disconnect = true;
}

/// Holds or releases a settings slider's thumb without laying out the settings screen.
pub fn hold_settings_slider(menu: &mut MenuRuntime, held: bool) {
    menu.preferences.settings.slider_pointer =
        held.then_some(launcher::menu::view::SettingsSliderPointer {
            option: launcher::menu::settings_options::SettingId::MaxFramerate.index() as u16,
            fraction: 0.5,
            mouse_input: false,
            captured_track: None,
        });
}

/// Reports the menu's local-world lifecycle flags to session fixtures.
pub fn local_world_state(menu: &MenuRuntime) -> (bool, bool) {
    (menu.play.local_world_active, menu.play.local_world_joined)
}

/// Plays the local world `id`, or none, without opening one.
pub fn set_playing_local_world(menu: &mut MenuRuntime, id: Option<&str>) {
    menu.play.local_world_active = id.is_some();
    menu.worlds.local_ui.world_id = id.map(str::to_owned);
}

/// Signs the menu in with pending world invites from `senders`, oldest last.
pub fn set_world_invites(menu: &mut MenuRuntime, senders: &[&str]) {
    menu.account.control_auth = Some(launcher::menu::auth::AuthState::Authenticated);
    std::sync::Arc::make_mut(&mut menu.catalog.social.state).invites = (1..)
        .zip(senders)
        .map(|(id, sender)| launcher::menu::social::WorldInvite {
            id,
            gamertag: (*sender).to_owned(),
            xuid: String::new(),
            expires: None,
        })
        .collect();
}

/// Rebinds a physical control in an isolated input fixture.
pub fn remap_control(
    menu: &mut MenuRuntime,
    row: usize,
    control: semantic_input::PhysicalControl,
) -> bool {
    std::sync::Arc::make_mut(&mut menu.preferences.settings_options).remap(row, control)
}

/// Arms a stored command without altering ordinary controls in an input fixture.
pub fn arm_command_macro(
    menu: &mut MenuRuntime,
    slot: usize,
    control: semantic_input::PhysicalControl,
    command: &str,
) -> bool {
    let settings = std::sync::Arc::make_mut(&mut menu.preferences.settings_options);
    settings.remap_macro(slot, control) && settings.set_macro_command(slot, command)
}

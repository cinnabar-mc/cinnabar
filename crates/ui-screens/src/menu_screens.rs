//! The session menus the client still opens through vanilla's screens: invites, and the disconnect
//! and join progress over a session. Each binds its screen globals from the menu's view and maps
//! the screen's pressed buttons back to menu actions. Screens bind strictly (an unbound visibility
//! flag reads false, as the vanilla screen controllers answer it), so each spec names the flags
//! its layout needs on.

use json_ui::{Context, DataSource, HitRegion, Scalar};
use serde_json::Value;

use launcher::menu::settings_sections::SETTINGS_SECTIONS;
use launcher::menu::{MenuAction, MenuScreen, MenuView, flow::MenuFlow};
use ui_engine::engine::screen::{Translate, translated};

/// The retail desktop context for this build's platform. It is built once; clones share its
/// variables, so screens built over it compare their contexts by pointer.
pub fn retail_context() -> Context {
    static RETAIL: std::sync::LazyLock<Context> =
        std::sync::LazyLock::new(|| Context::retail(cfg!(target_os = "macos")));
    RETAIL.clone()
}

/// The screen a menu state opens and what it binds.
pub struct MenuScreenData {
    pub reference: &'static str,
    pub context: Context,
    pub data: DataSource,
}

pub(super) fn text(value: impl Into<String>) -> Scalar {
    Scalar::Text(value.into())
}

pub(super) fn flags(data: &mut DataSource, on: &[&str]) {
    for name in on {
        data.set_global(*name, Scalar::Bool(true));
    }
}

/// The world-modal progress panel the overworld loading screen also wraps; its dirt backdrop needs
/// block textures the menu engine does not carry.
const LOCAL_WORLD_PROGRESS_SCREEN: &str = "progress.world_convert_modal_progress_screen";
const DISCONNECT_SCREEN: &str = "disconnect.disconnect_screen";

/// The vanilla screen and context whose scene policy `view` follows, which OreUI routes keep too;
/// `None` for states without one.
pub fn scene_target(view: &MenuView) -> Option<(&'static str, Context)> {
    if view.out_of_game() {
        return None;
    }
    let context = base_context();
    Some(match view.flow() {
        MenuFlow::LocalProgress => (LOCAL_WORLD_PROGRESS_SCREEN, context),
        MenuFlow::Connecting => (super::join_progress::screen(&view.feeds.join), context),
        MenuFlow::Disconnect => (DISCONNECT_SCREEN, context),
        MenuFlow::SignIn | MenuFlow::RealmMembership | MenuFlow::Screen => (
            view.json_ui_menu_reference()?,
            match view.screen {
                MenuScreen::Settings => settings_context(context),
                MenuScreen::Invite => super::invite_screen::context(view, context),
                _ => context,
            },
        ),
    })
}

/// The session screen JSON-UI draws for `view`, or `None` for the routes OreUI owns.
pub fn screen_data(view: &MenuView, translate: Translate<'_>) -> Option<MenuScreenData> {
    let (reference, mut context) = scene_target(view)?;
    let mut data = DataSource::new();
    data.set_strict(true);
    match view.flow() {
        MenuFlow::LocalProgress => {
            local_world_progress(&mut data, translate, view.local.progress.as_ref()?);
        }
        MenuFlow::Connecting => {
            super::join_progress::bind(&view.feeds.join, &mut data, translate);
        }
        MenuFlow::Disconnect => {
            disconnect(&mut data, translate, view.disconnect_message.as_deref()?);
            if view.can_reconnect {
                context = context.with_flag("cinnabar_reconnect", true).with_var(
                    "cinnabar_reconnect_text",
                    Value::String(translated(translate, "cinnabar.reconnect", "Reconnect")),
                );
            }
        }
        MenuFlow::SignIn | MenuFlow::RealmMembership | MenuFlow::Screen
            if view.screen == MenuScreen::Invite =>
        {
            super::invite_screen::bind(view, &mut data, translate);
        }
        MenuFlow::SignIn | MenuFlow::RealmMembership | MenuFlow::Screen => return None,
    }
    Some(MenuScreenData {
        reference,
        context,
        data,
    })
}

/// Words the disconnect `error` as vanilla does.
fn disconnect(data: &mut DataSource, translate: Translate<'_>, error: &str) {
    use launcher::menu::disconnect::{DisconnectBody, body_fallback, describe};
    let words = describe(error);
    data.set_global(
        "#title_text",
        text(translated(translate, words.title.0, words.title.1)),
    );
    let body = match words.body {
        DisconnectBody::Key(key) => translated(translate, key, body_fallback(key)),
        DisconnectBody::Server(message) => message,
    };
    data.set_global("#disconnect_text", text(body));
}

/// The local-world loading screen: vanilla's "Starting World" title over the current stage,
/// a determinate bar when the stage knows its total, and Cancel until the join starts.
fn local_world_progress(
    data: &mut DataSource,
    translate: Translate<'_>,
    progress: &launcher::local_worlds::Progress,
) {
    use launcher::local_worlds::Stage;
    let (title, message) = match progress.stage {
        Stage::StartingServer => (
            translated(
                translate,
                "progressScreen.title.connectingLocal",
                "Starting World",
            ),
            translated(
                translate,
                "progressScreen.message.building",
                "Building terrain",
            ),
        ),
        Stage::Connecting => (
            translated(
                translate,
                "progressScreen.title.connectingLocal",
                "Starting World",
            ),
            translated(
                translate,
                "progressScreen.message.locating",
                "Locating server",
            ),
        ),
        stage => (
            translated(
                translate,
                "progressScreen.title.connectingLocal",
                "Starting World",
            ),
            stage.title().to_owned(),
        ),
    };
    data.set_global("#title_text", text(title));
    let detail = match progress.stage {
        Stage::StartingServer | Stage::Connecting => message,
        _ if progress.detail.is_empty() => message,
        _ => format!("{message}\n{}", progress.detail),
    };
    data.set_global("#progress_text", text(detail));
    match progress.fraction {
        Some(fraction) => {
            flags(data, &["#loading_bar_visible"]);
            // The fancy bar binds this as its `#clip_ratio`: the share clipped away.
            data.set_global(
                "#loading_bar_percentage",
                Scalar::Num(1.0 - f64::from(fraction)),
            );
            data.set_global("#loading_bar_total_amount", Scalar::Num(1000.0));
            data.set_global(
                "#loading_bar_current_amount",
                Scalar::Num((f64::from(fraction) * 1000.0).round()),
            );
        }
        None => flags(data, &["#bar_animation_visible"]),
    }
    if progress.stage != Stage::Connecting {
        flags(data, &["#cancel_visible"]);
        data.set_global(
            "#cancel_button_text",
            text(translated(translate, "gui.cancel", "Cancel")),
        );
    }
}

/// Every session menu's context before its own vars.
fn base_context() -> Context {
    retail_context().with_flag("can_quit", true).with_var(
        "play_button_target",
        Value::String("button.menu_play".into()),
    )
}

/// The static vars vanilla's settings screen sets for the global settings a
/// desktop client opens from the start screen: no world, realm or creation state.
fn settings_context(context: Context) -> Context {
    let flags: &[(&str, bool)] = &[
        ("include_controls_and_settings_sections", true),
        // Set when "/settings" resolves to JSON UI, as retail does with the
        // `mc-new-settings-screen` flight off.
        ("include_migrated_json_ui_settings_tabs", true),
        // The general sub-controller's vars on a desktop platform.
        ("show_fullscreen_toggle", true),
        ("supports_user_configured_safezone", true),
        ("feedback_visible", true),
        ("is_global_texture_packs_visible", true),
        ("supports_cross_platform_play_toggle", false),
        ("is_world_create", false),
        ("is_world_edit", false),
        ("is_template_create", false),
        ("is_realms_edit", false),
        ("is_realm_slot", false),
        ("is_mp_host", false),
        ("is_mp_client", false),
        ("non_config_realms_env", false),
        ("realms_pack_feature_enabled", false),
        ("gamepad_supported", true),
        ("keyboard_and_mouse_supported", true),
        ("touch_supported", false),
        ("supports_flite_tts", false),
        ("platform_tts_exists", false),
        ("ignore_creator_section", false),
        ("may_include_world_section", false),
        ("ignore_global_resources_section", false),
        ("ignore_storage_section", false),
        ("ignore_profile_switch_account_button", false),
        ("ignore_profile_sso_toggle", true),
        ("ignore_profile_sign_out_button", false),
        ("ignore_controller_layout", false),
        ("edu_ignore_cloud_storage", true),
        ("storage_location_switch_enabled", false),
        ("copy_interal_storage_button_enabled", false),
        ("show_preview_button", false),
        ("show_preview_app1_button", false),
        ("show_preview_app2_button", false),
        ("debug_settings", false),
        ("party_settings_enabled", false),
        // Select vanilla's compact treatment; the live retail flight remains unverified.
        ("settings_spatial_pattern_fix_enabled", false),
        ("display_copyright_info", false),
        ("is_pregame", true),
        ("is_editor_mode_enabled", false),
    ];
    let context = flags.iter().fold(context, |context, (name, value)| {
        context.with_flag(name, *value)
    });
    SETTINGS_SECTIONS
        .iter()
        .fold(context, |context, (name, index)| {
            context.with_var(name, Value::from(*index))
        })
}

/// The menu action a pressed region means on `view`'s screen.
pub fn action_for(view: &MenuView, region: &HitRegion) -> Option<MenuAction> {
    if view.screen == MenuScreen::Invite
        && let Some(action) = super::invite_screen::action(region)
    {
        return Some(action);
    }
    Some(match region.pressed.as_deref()? {
        "button.cinnabar_reconnect" if view.disconnect_message.is_some() && view.can_reconnect => {
            MenuAction::Reconnect
        }
        // The local-world loading screen's Cancel closes the world.
        "button.menu_exit" if view.local.progress.is_some() => {
            MenuAction::LocalWorld(launcher::menu::LocalWorldAction::Back)
        }
        // Leaves the screen; over a join the menu drops it where vanilla cannot cancel.
        "button.menu_exit" => MenuAction::AddBack,
        // Acknowledging a disconnect clears it (every action does).
        "button.menu_continue" | "button.menu_leave_screen" | "button.menu_select" => {
            MenuAction::DismissDialog
        }
        _ => return None,
    })
}

#[cfg(test)]
mod tests;

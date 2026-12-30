//! Shared production commit-to-input authority registrations.
use super::*;
use crate::runtime::world::{advance_dimension_transfer, drain_committed_ui_before_authority};
use crate::ui_runtime::idle_screens::{IdleScreenReaders, screen_readers_due};

/// UI readers that leave the whole frame's input to a server experience's consent prompt.
///
/// Consent ownership changes only before semantic sampling, so one set condition covers every
/// reader in the authority chain.
#[derive(bevy::prelude::SystemSet, Debug, Clone, Copy, PartialEq, Eq, Hash)]
struct OrdinaryInputSet;

/// World carriers are installed atomically at startup or in Last, never between ingress readers.
#[derive(bevy::prelude::SystemSet, Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(super) struct WorldIngress;

/// The production registration of the in-world inventory key, off-hand swap and held-book
/// readers. They stay out of `RawInputReaders`: a world tap presses Use a few frames after its
/// finger lifts, on a frame that may carry no raw input, and the reader must still see that press.
pub(crate) fn world_inventory_keys()
-> bevy::ecs::schedule::ScheduleConfigs<bevy::ecs::system::ScheduleSystem> {
    drive_world_inventory_keys.in_set(OrdinaryInputSet)
}

pub(crate) fn configure_client_authority_systems(app: &mut App) {
    configure_emote_swing_cancellation(app);
    app.init_resource::<crate::semantic_controls::gyro::GyroRuntime>()
        .init_resource::<client_state::GyroTurn>()
        .add_systems(
            Update,
            crate::semantic_controls::gyro::sample_gyro
                .after(finalize_semantic_input_after_ui_authority)
                .in_set(ClientFrameSet::SemanticFinalize),
        );
    app.init_resource::<client_interaction::movement::LocomotionState>();
    app.init_resource::<crate::ui_runtime::touch_pointer::UiPointerSource>();
    app.init_resource::<crate::ui_runtime::touch_pointer::UiTouchStep>();
    app.init_resource::<crate::ui_runtime::touch_pointer::UiTouchStarts>();
    if launcher::TOUCH_PRIMARY {
        crate::platform_devices::configure_hybrid_input(app);
        app.add_systems(
            bevy::prelude::PreUpdate,
            crate::ui_runtime::touch_pointer::emulate_ui_pointer
                .after(bevy::window::WindowEventSystems)
                .before(bevy::input::InputSystems),
        );
    }
    if cfg!(target_os = "android") {
        crate::platform_devices::configure_android_devices(app);
        app.add_systems(
            bevy::prelude::PreUpdate,
            crate::ui_runtime::platform_back::press_mouse_back_for_platform_back
                .after(bevy::input::InputSystems),
        );
    }
    app.add_systems(
        bevy::prelude::Startup,
        (
            client_packs::resource_packs::initialize_overlay_texture_limit,
            crate::runtime::network::initialize_actor_geometry_budget,
        ),
    );
    app.add_plugins((
        client_presentation::ClientPresentationPlugin,
        client_shell::ClientShellPlugin,
    ))
    .add_message::<client_audio::audio_ingress::SequencedAudioEvent>()
    .add_message::<bevy::input::mouse::MouseWheel>()
    .init_resource::<WorldStreamFramePoll>()
    .init_resource::<crate::ui_runtime::presentation::publish::PreparedUiPublication>()
    .init_resource::<client_state::ScreenInputConsumed>()
    .init_resource::<client_shell::ui_resources::FrameInputOwner>()
    .add_systems(
        Update,
        (drive_gameplay_touch_targets, collect_raw_input)
            .chain()
            .in_set(ClientFrameSet::RawInput),
    )
    .configure_sets(
        Update,
        WorldIngress.run_if(
            bevy::prelude::resource_exists::<
                client_interaction::movement::PhysicsCollisionRegistries,
            >,
        ),
    )
    .add_systems(
        Update,
        route_semantic_input.in_set(ClientFrameSet::SemanticSample),
    )
    .add_systems(
        Update,
        (
            crate::ui_runtime::input_owner::decide_input_owner,
            crate::ui_runtime::scene_stack::close_scenes_on_player_hurt,
            drive_sign_editor
                .in_set(OrdinaryInputSet)
                .in_set(IdleScreenReaders),
            drive_command_block
                .in_set(OrdinaryInputSet)
                .in_set(IdleScreenReaders),
            drive_server_form_input.in_set(OrdinaryInputSet),
            // Runs while consent owns input too, to drain the ordered events it must not replay.
            crate::ui_runtime::data_driven::drive_data_driven_input,
            crate::ui_runtime::emotes::drive_emote_input.in_set(IdleScreenReaders),
            crate::ui_runtime::mob_effects::drive_mob_effect_screen_input.in_set(IdleScreenReaders),
            drive_chat_ui_actions
                .in_set(OrdinaryInputSet)
                .in_set(IdleScreenReaders),
            drain_inventory_authority,
            drive_chat_keyboard_input
                .in_set(OrdinaryInputSet)
                .before(client_state::ShellFrameSet::MenuInput),
            drive_inventory_ui_actions.after(client_state::ShellFrameSet::MenuInput),
            drive_menu_services,
            crate::session::hide_window_before_exit,
            drive_session.in_set(client_state::ShellFrameSet::Session),
            crate::render_distance::apply_render_distance
                .after(client_state::ShellFrameSet::WindowSettings),
            synchronize_semantic_input_authority.after(client_state::ShellFrameSet::Focus),
            world_inventory_keys(),
        )
            .chain()
            .in_set(ClientFrameSet::UiAuthority),
    )
    .configure_sets(
        Update,
        OrdinaryInputSet.run_if(client_extensions::server_experiences::input::ordinary_input),
    )
    .configure_sets(Update, IdleScreenReaders.run_if(screen_readers_due))
    .add_systems(
        Update,
        finalize_semantic_input_after_ui_authority
            .after(client_state::ShellFrameSet::FinalFocus)
            .in_set(ClientFrameSet::SemanticFinalize),
    )
    .configure_sets(
        Update,
        client_state::ShellFrameSet::GameplayControls
            .after(crate::camera::update_cursor_capture)
            .before(client_interaction::camera::update_look),
    )
    .add_systems(
        Update,
        reconcile_world_stream_before_physics
            .in_set(WorldIngress)
            .after(receive_network_events)
            .before(drain_committed_ui_before_authority)
            .before(ClientFrameSet::UiAuthority)
            .before(ClientFrameSet::Physics),
    )
    .add_systems(
        Update,
        crate::ui_runtime::outbound::reconcile_mining_inventory
            .after(reconcile_world_stream_before_physics)
            .before(drain_committed_ui_before_authority)
            .before(ClientFrameSet::UiAuthority),
    )
    .add_systems(
        Update,
        advance_dimension_transfer
            .in_set(WorldIngress)
            .after(reconcile_world_stream_before_physics)
            .after(ClientFrameSet::UiAuthority)
            .before(ClientFrameSet::SemanticFinalize),
    )
    .add_systems(
        Update,
        drain_committed_ui_before_authority
            .in_set(WorldIngress)
            .after(reconcile_world_stream_before_physics)
            .before(ClientFrameSet::UiAuthority),
    )
    .add_systems(
        Update,
        crate::ui_runtime::data_driven::publish_host_screens
            .before(drain_committed_ui_before_authority),
    );
}

/// Cancels local dances after swing admission and before the frame samples its actor and UI poses.
pub(crate) fn configure_emote_swing_cancellation(app: &mut App) {
    app.add_systems(
        Update,
        crate::ui_runtime::emotes::cancel_emote_from_swing
            .after(ClientFrameSet::NetworkSend)
            .before(ClientFrameSet::ActorPreparation),
    );
}

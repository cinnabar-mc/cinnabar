//! Shared ECS contracts for the client plugins.
//!
//! This crate contains resource wrappers, frame sets and observations only.
//! Domain crates own state transitions; edge plugins own systems and publication.

use bevy::prelude::{Deref, DerefMut, Resource, SystemSet};

/// The ordered frame boundaries shared by the client plugins.
#[derive(SystemSet, Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ClientFrameSet {
    RawInput,
    SemanticSample,
    UiAuthority,
    SemanticFinalize,
    Physics,
    Camera,
    Interaction,
    NetworkSend,
    WorldPublication,
    ActorPreparation,
    UiPreparation,
    ActorFinalization,
    ActorPublication,
    UiPublication,
}

/// Optional developer camera input, after physical look and before movement.
#[derive(SystemSet, Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ModCameraInputSet;

/// Shared player authority for network, UI and movement systems.
#[derive(Clone, Debug, Resource, Deref, DerefMut)]
pub struct PlayerRuntime(pub player_state::PlayerState);

/// The latest settings revision consumed by client subsystems.
#[derive(Clone, Debug, Default, Resource, Deref, DerefMut)]
pub struct RuntimeSettings(pub ui::settings_state::SettingsState);

/// The finalized semantic action frame consumed by gameplay and presentation.
#[derive(Clone, Debug, Default, Resource, Deref, DerefMut)]
pub struct SemanticInputSnapshot(pub semantic_input::finalized::FinalizedInput);

pub mod devices;
pub use devices::{
    ConnectedPhysicalDevices, DetectedGameplayInputMode, EffectiveGameplayInputMode,
};

/// Additional physical camera turn, in degrees, replaced after semantic input each frame.
#[derive(Resource, Default)]
pub struct GyroTurn(pub [f32; 2]);
impl session_scope::ProcessScoped for GyroTurn {}

/// Screen ownership published by the shell for the current gameplay frame.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Resource)]
pub struct ScreenFocus {
    /// Whether a launcher or pause menu is visible.
    pub menu_visible: bool,
    /// Whether the UI owns player input independently of pack scene flags.
    pub ui_focused: bool,
    /// Whether the active screen stack absorbs gameplay input.
    pub absorbs_input: bool,
    /// The UI's cursor request, absent when there is no UI runtime.
    pub steals_mouse: Option<bool>,
    /// Whether the top screen draws its own cursor in the OS pointer's place.
    pub draws_cursor: bool,
}

/// Each frame replaces it whole from the open menu and UI, with or without a session.
impl session_scope::ProcessScoped for ScreenFocus {}

/// Menu-configured controls sampled by the shell for gameplay consumers.
#[derive(Clone, Copy, Debug, Default, PartialEq, Resource)]
pub struct GameplayScreenControls {
    pub pick_block_pressed: bool,
    /// Ctrl is held, so picks without an ordered input edge request the target's data.
    pub pick_block_with_data: bool,
    pub spyglass_mouse_damping: f32,
    pub spyglass_gamepad_damping: f32,
    /// Hide HUD (F1) is on, so gameplay overlays such as the block selection are not drawn.
    pub hide_hud: bool,
}

/// Interaction phases whose surrounding world and transport adapters share the frame.
#[derive(SystemSet, Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ClientInteractionSet {
    HotbarSend,
    RetainPick,
}

/// Runtime boundaries that app-owned ingress and world adapters order against.
#[derive(SystemSet, Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum RuntimeFrameSet {
    /// Refills the shared publication allowance before ingress or world publication.
    PublicationBudget,
}

/// Retained desktop input ownership shared by the shell and camera.
#[derive(Debug, Default, Resource, Deref, DerefMut)]
pub struct CursorFocus(pub semantic_input::cursor_focus::CursorFocus);

/// Present while a developer controller drives input without OS cursor capture.
#[derive(Debug, Default, Resource)]
pub struct DrivenInput;

/// Consent owns the whole input frame, including its dismissal frame.
#[derive(Default, Resource)]
pub struct ConsentInput(pub bool);

/// A join requested by the menu and consumed by the session controller.
#[derive(Clone, Debug)]
pub struct JoinIntent {
    pub address: String,
    pub auth_cache: Option<std::path::PathBuf>,
    /// An invite or a transfer chose this server, even if the player retries it. A transfer
    /// between two loopback servers does not count.
    pub requires_server_trust: bool,
    /// Joins the launcher core's opened local world instead of the address.
    pub local_world: bool,
}

/// Session ownership presented by the menu.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct SessionStatus {
    pub connecting: bool,
    pub owns_directory: bool,
}

#[cfg(not(target_arch = "wasm32"))]
/// Session facts consumed by the desktop presence driver.
#[derive(Default, Resource)]
pub struct PresenceObservation {
    pub has_world: bool,
    pub failed: bool,
    pub players: Option<u32>,
    pub target: Option<rich_presence::Target>,
}

/// Shell boundaries used to order session and gameplay adapters without plugin edges.
#[derive(SystemSet, Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ShellFrameSet {
    MenuInput,
    Session,
    WindowSettings,
    Focus,
    FinalFocus,
    GameplayControls,
    Presence,
}

/// Consumes consent input after the experience controller and before ordinary input.
#[derive(SystemSet, Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ExperienceInputSet;

/// The emote wheel or mob effect screen consumed the sampled input before gameplay finalization.
#[derive(Resource, Default)]
pub struct ScreenInputConsumed(pub bool);

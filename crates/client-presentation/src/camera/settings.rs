//! Retained player preferences and camera-rig configuration.

use bevy::prelude::{EulerRot, Quat, Resource, Vec3};
use semantic_input::PerspectiveMode;
use ui::UserSettings;

/// The server-policy feature ID of the player's freelook binding.
pub const FREELOOK_FEATURE: &str = "cinnabar:freelook";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CameraSettingsError {
    StaleGeneration { previous: u64, actual: u64 },
    NonFiniteFov,
    FovOutOfRange,
}

/// Monotonic settings snapshots prevent stale or malformed UI updates from changing the camera.
#[derive(Resource, Debug, Clone, Copy)]
pub struct CameraSettingsAuthority {
    generation: u64,
    horizontal_fov_degrees: f32,
    anti_aliasing_samples: u32,
    motion_blur: ui::MotionBlurQuality,
    smaa_mode: ui::SmaaMode,
    perspective: PerspectiveMode,
    configured_perspective: PerspectiveMode,
    mod_perspective: Option<PerspectiveMode>,
    view_yaw_offset: f32,
    pub(super) freelook: bool,
    /// The connected server's policy disables the player's freelook binding.
    pub(super) freelook_denied: bool,
    presented_view: Option<PresentedView>,
    death_rotation: Option<Quat>,
    feel: CameraFeelSettings,
    game_sensitivity: super::look::GameSensitivity,
    gamepad_game_sensitivity: super::look::GameSensitivity,
    rig: Option<CameraRig>,
    /// A developer-scripted camera is rendering the scene from outside the body.
    scripted_view: bool,
    view_scale: [f32; 2],
    view_tilt: Option<ViewTilt>,
    hand_motion: HandMotion,
    outlines_actors: bool, // A mod may currently outline drawn actors.
}

/// A mod's current-frame first-person hand presentation; the default is the native hand.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct HandMotion {
    /// Scales the hand trailing the look, 0..1.
    pub sway: f32,
    /// Scales the hand's walking bob and airborne tilt, 0..1.
    pub bob: f32,
    /// Multiplies the local arm swing animation's speed.
    pub swing_speed: f32,
}

impl Default for HandMotion {
    /// The native hand.
    fn default() -> Self {
        Self {
            sway: 1.0,
            bob: 1.0,
            swing_speed: 1.0,
        }
    }
}

/// A packet mod's detached camera pose, presented instead of the body's camera.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PresentedView {
    pub position: Vec3,
    pub rotation: Quat,
    /// Look input turns this view instead of the body.
    pub capture_look: bool,
    /// The walking, jump and sneak bindings stop moving the body.
    pub capture_movement: bool,
}

/// A mod's current-frame tilt of the first-person view, in degrees, applied where the native
/// damage shake is.
///
/// Positive pitch turns the view up. Positive roll turns it about the view direction the way
/// the native shake does for a hit without direction: the view's right edge rises, so the
/// world appears to turn clockwise. The native shake of angle `a` from hurt direction `d` is
/// approximately roll `a cos d` and pitch `-a sin d`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ViewTilt {
    pub roll_degrees: f32,
    pub pitch_degrees: f32,
    /// Removes the native damage shake; death rotation and view bob remain.
    pub suppress_hurt_shake: bool,
}

impl ViewTilt {
    /// The tilt as a rotation of the camera in its own frame: pitch about its right axis,
    /// then roll about its view axis.
    #[must_use]
    pub fn rotation(self) -> Quat {
        Quat::from_euler(
            EulerRot::YXZ,
            0.0,
            self.pitch_degrees.to_radians(),
            self.roll_degrees.to_radians(),
        )
    }
}

/// A local mod's third-person boom: camera-local blocks (x right, y up, z back), roll and FOV change.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CameraRig {
    pub offset: Vec3,
    pub roll_radians: f32,
    pub fov_delta_degrees: f32,
}

/// Camera feel toggles and scales mirrored from retained settings, already sanitized.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CameraFeelSettings {
    pub fov_effects_scale: f32,
    pub distortion_scale: f32,
    pub view_bobbing: ui::ViewBobbing,
    pub cinematic_camera: bool,
    pub camera_shake: bool,
    pub damage_bob: f32,
    /// Java Edition 1.7 player animations, hand motion and view bob.
    pub java_animations: bool,
    /// Attack swing, hurt, glint and view-bob rules.
    pub combat_visuals: render_api::CombatVisuals,
    /// Whether server-pack custom held-item models are drawn.
    pub show_custom_item_models: bool,
    /// Whether other players' catalog cosmetics and their effects are drawn.
    pub show_other_player_cosmetics: bool,
    pub entity_shadows: bool,
    pub fast_math: bool,
    /// The player's chosen distance for everything but players. Actors use
    /// [`CameraSettingsAuthority::actor_distance`] instead.
    pub entity_distance: render_api::EntityDistance,
    pub touch_look_sensitivity: f32,
}

impl CameraFeelSettings {
    /// Sanitizes feel settings as one retained camera snapshot.
    fn from_settings(settings: &UserSettings) -> Self {
        let unit = |value: f32| {
            if value.is_finite() {
                value.clamp(0.0, 1.0)
            } else {
                1.0
            }
        };
        Self {
            fov_effects_scale: unit(settings.video.fov_effects_scale),
            distortion_scale: unit(settings.video.distortion_scale),
            view_bobbing: settings.video.view_bobbing,
            cinematic_camera: settings.video.cinematic_camera,
            camera_shake: settings.video.camera_shake,
            damage_bob: unit(settings.video.damage_bob),
            java_animations: settings.video.java_animations,
            combat_visuals: settings.video.combat_visuals,
            show_custom_item_models: settings.video.show_custom_item_models,
            show_other_player_cosmetics: settings.video.show_other_player_cosmetics,
            entity_distance: settings.video.entity_distance,
            entity_shadows: settings.video.entity_shadows,
            fast_math: settings.video.fast_math,
            touch_look_sensitivity: settings.controls.touch_look_sensitivity,
        }
    }
}

impl Default for CameraSettingsAuthority {
    fn default() -> Self {
        let settings = UserSettings::default();
        Self {
            generation: 0,
            horizontal_fov_degrees: settings.video.horizontal_fov_degrees,
            anti_aliasing_samples: settings.video.anti_aliasing_samples,
            motion_blur: settings.video.motion_blur,
            smaa_mode: settings.video.smaa_mode,
            perspective: settings.gameplay.default_perspective,
            configured_perspective: settings.gameplay.default_perspective,
            mod_perspective: None,
            view_yaw_offset: 0.0,
            freelook: false,
            freelook_denied: false,
            presented_view: None,
            death_rotation: None,
            feel: CameraFeelSettings::from_settings(&settings),
            game_sensitivity: Default::default(),
            gamepad_game_sensitivity: Default::default(),
            rig: None,
            scripted_view: false,
            view_scale: [1.0, 1.0],
            view_tilt: None,
            hand_motion: HandMotion::default(),
            outlines_actors: false,
        }
    }
}

impl session_scope::SessionScoped for CameraSettingsAuthority {
    /// Preferences and local overrides stay; what the server or its client parts decided ends.
    fn next_session(&mut self) -> Self {
        Self {
            freelook_denied: false,
            death_rotation: None,
            outlines_actors: false,
            ..*self
        }
    }
}

impl CameraSettingsAuthority {
    /// Presents a mod's detached view and routes look input to it while it captures look;
    /// release returns look to the body. The look pass has already resolved whether a held
    /// user freelook is admitted.
    pub fn apply_presented_view(
        &mut self,
        view: &mut crate::local_player::LocalViewPose,
        presented: Option<PresentedView>,
        user_freelook: bool,
    ) {
        let previous = self.captures_look();
        self.set_presented_view(presented);
        let capture = self.captures_look();
        if capture || previous {
            view.set_freelook(capture || user_freelook && self.freelook && !self.freelook_denied);
        }
    }

    /// Stops the player's freelook, even while held, until the server allows it again. The
    /// binding and saved settings are untouched, and a mod's own presented view is unaffected.
    pub const fn set_freelook_denied(&mut self, denied: bool) {
        self.freelook_denied = denied;
    }

    /// Whether the connected server currently denies the player's freelook.
    #[must_use]
    pub const fn freelook_denied(&self) -> bool {
        self.freelook_denied
    }

    /// Atomically accepts newer settings after validating their FOV.
    pub fn replace(
        &mut self,
        generation: u64,
        settings: &UserSettings,
    ) -> Result<(), CameraSettingsError> {
        if generation <= self.generation {
            return Err(CameraSettingsError::StaleGeneration {
                previous: self.generation,
                actual: generation,
            });
        }
        let fov = settings.video.horizontal_fov_degrees;
        if !fov.is_finite() {
            return Err(CameraSettingsError::NonFiniteFov);
        }
        if !(ui::MIN_FOV_DEGREES as f32..=ui::MAX_FOV_DEGREES as f32).contains(&fov) {
            return Err(CameraSettingsError::FovOutOfRange);
        }
        self.generation = generation;
        self.horizontal_fov_degrees = fov;
        self.anti_aliasing_samples = settings.video.anti_aliasing_samples;
        self.motion_blur = settings.video.motion_blur;
        self.smaa_mode = settings.video.smaa_mode;
        if self.configured_perspective != settings.gameplay.default_perspective {
            self.configured_perspective = settings.gameplay.default_perspective;
            self.perspective = self.configured_perspective;
        }
        self.feel = CameraFeelSettings::from_settings(settings);
        self.game_sensitivity
            .set_sensitivity(settings.controls.mouse_sensitivity);
        self.gamepad_game_sensitivity
            .set_sensitivity(settings.controls.gamepad_look_sensitivity);
        Ok(())
    }

    #[must_use]
    /// Identifies the latest accepted settings snapshot.
    pub const fn generation(&self) -> u64 {
        self.generation
    }

    /// Returns the requested sample count; the renderer clamps it to device support.
    pub const fn anti_aliasing_samples(&self) -> u32 {
        self.anti_aliasing_samples
    }

    /// Returns the optional camera-only motion blur quality.
    pub const fn motion_blur(&self) -> ui::MotionBlurQuality {
        self.motion_blur
    }

    /// Returns the spatial filter preference independently of device sample counts.
    pub const fn smaa_mode(&self) -> ui::SmaaMode {
        self.smaa_mode
    }

    /// The Bedrock FOV setting is vertical for a full-window viewport. The
    /// legacy accessor name is retained with the settings storage field.
    #[must_use]
    pub const fn horizontal_fov_degrees(&self) -> f32 {
        self.horizontal_fov_degrees
    }

    /// A rig or held freelook presents third-person-back so the local body renders and the viewmodel hides.
    /// While the death view is on, first person also presents third-person-back so the body's death
    /// shows; a chosen third-person mode is kept.
    #[must_use]
    pub const fn perspective(&self) -> PerspectiveMode {
        let perspective = match self.mod_perspective {
            Some(view) => view,
            None => self.perspective,
        };
        if self.presented_view.is_some()
            || self.rig.is_some()
            || self.freelook
            || (self.death_rotation.is_some()
                && matches!(perspective, PerspectiveMode::FirstPerson))
        {
            PerspectiveMode::ThirdPersonBack
        } else {
            perspective
        }
    }

    /// The perspective the local body is drawn for: `perspective`, except that a scripted camera filming
    /// from outside the body draws it as third-person-back. Only drawing reads this; anything a server
    /// can observe, such as aim-assist activation, keeps reading `perspective`.
    #[must_use]
    pub fn rendered_perspective(&self) -> PerspectiveMode {
        match self.perspective() {
            PerspectiveMode::FirstPerson if self.scripted_view => PerspectiveMode::ThirdPersonBack,
            perspective => perspective,
        }
    }

    /// Whether the local player's death currently overrides first person.
    #[must_use]
    pub const fn death_view(&self) -> bool {
        self.death_rotation.is_some()
    }

    /// The fixed camera heading while the local player is dead: level, facing the way the body
    /// faced when it died. Look input does not turn it.
    #[must_use]
    pub const fn death_rotation(&self) -> Option<Quat> {
        self.death_rotation
    }

    /// Turns the death view on while the local player is dead, snapping the camera to a level
    /// heading from `body_rotation`'s yaw. The stored perspective is untouched, so clearing it
    /// restores the player's own mode.
    pub fn set_death_view(&mut self, body_rotation: Option<Quat>) {
        self.death_rotation = body_rotation.map(|rotation| {
            let (yaw, _, _) = rotation.to_euler(EulerRot::YXZ);
            Quat::from_rotation_y(yaw)
        });
    }

    #[must_use]
    /// Returns the optional local camera rig override.
    pub const fn rig(&self) -> Option<CameraRig> {
        self.rig
    }

    /// Selects a detached view; a non-finite pose or none releases local view ownership.
    pub fn set_presented_view(&mut self, view: Option<PresentedView>) {
        self.presented_view =
            view.filter(|view| view.position.is_finite() && view.rotation.is_finite());
    }

    /// The current mod-presented view, without changing the player's saved perspective.
    pub const fn presented_view(&self) -> Option<PresentedView> {
        self.presented_view
    }

    /// Whether look input turns the presented view instead of the body.
    pub fn captures_look(&self) -> bool {
        self.presented_view.is_some_and(|view| view.capture_look)
    }

    /// Whether the walking, jump and sneak bindings stop moving the body.
    pub fn captures_movement(&self) -> bool {
        self.presented_view
            .is_some_and(|view| view.capture_movement)
    }

    /// Applies ephemeral view multipliers without changing saved FOV, sensitivity or perspective.
    /// Invalid native values restore the neutral view.
    pub fn set_view_scale(&mut self, fov_scale: f32, look_scale: f32) {
        self.view_scale = if fov_scale.is_finite()
            && look_scale.is_finite()
            && fov_scale > 0.0
            && fov_scale <= 1.0
            && look_scale > 0.0
            && look_scale <= 1.0
        {
            [fov_scale, look_scale]
        } else {
            [1.0, 1.0]
        };
    }

    /// Current-frame multiplier applied after ordinary FOV effects.
    pub const fn fov_scale(&self) -> f32 {
        self.view_scale[0]
    }

    /// Current-frame multiplier applied to calibrated look deltas for every input mode.
    pub const fn look_scale(&self) -> f32 {
        self.view_scale[1]
    }

    /// Applies a mod's current-frame view tilt; non-finite angles restore the native view.
    /// Saved preferences, look and movement are unchanged.
    pub fn set_view_tilt(&mut self, tilt: Option<ViewTilt>) {
        self.view_tilt =
            tilt.filter(|tilt| tilt.roll_degrees.is_finite() && tilt.pitch_degrees.is_finite());
    }

    /// Applies a mod's current-frame hand presentation; none, or out-of-range values, restore
    /// the native hand.
    pub fn set_hand_motion(&mut self, motion: Option<HandMotion>) {
        self.hand_motion = motion
            .filter(|m| {
                (0.0..=1.0).contains(&m.sway)
                    && (0.0..=1.0).contains(&m.bob)
                    && m.swing_speed.is_finite()
                    && m.swing_speed > 0.0
            })
            .unwrap_or_default();
    }

    /// The current hand presentation, native when no mod sets one.
    pub const fn hand_motion(&self) -> HandMotion {
        self.hand_motion
    }

    /// The current mod view tilt, if any.
    pub const fn view_tilt(&self) -> Option<ViewTilt> {
        self.view_tilt
    }

    /// The tilt's camera-frame rotation; identity without one.
    pub fn view_tilt_rotation(&self) -> Quat {
        self.view_tilt.map_or(Quat::IDENTITY, ViewTilt::rotation)
    }

    /// Damage shake strength: the player's damage bob, or none while a tilt suppresses it.
    pub fn hurt_shake_intensity(&self) -> f32 {
        if self.view_tilt.is_some_and(|tilt| tilt.suppress_hurt_shake) {
            0.0
        } else {
            self.feel.damage_bob
        }
    }

    /// Marks a developer-scripted camera as active, so the local body is drawn in its shots without
    /// changing the player's perspective; clearing stops drawing it.
    pub fn set_scripted_view(&mut self, active: bool) {
        self.scripted_view = active;
    }

    /// Non-finite rigs are dropped; `None` restores the player's own perspective.
    pub fn set_rig(&mut self, rig: Option<CameraRig>) {
        self.rig = rig.filter(|rig| {
            rig.offset.is_finite()
                && rig.roll_radians.is_finite()
                && rig.fov_delta_degrees.is_finite()
        });
    }

    #[must_use]
    /// Returns the sanitized camera feel settings.
    pub const fn feel(&self) -> &CameraFeelSettings {
        &self.feel
    }

    /// Records whether any mod may outline actors, which keeps [`Self::actor_distance`] full.
    pub const fn set_outlines_actors(&mut self, active: bool) {
        self.outlines_actors = active;
    }

    /// Whether any mod may currently outline actors.
    #[must_use]
    pub const fn outlines_actors(&self) -> bool {
        self.outlines_actors
    }

    /// How far non-player actors, paintings and effects drawn from them animate and draw.
    /// Mods can only outline actors that are drawn, so this is full while any mod may do so.
    /// Dropped items cannot be outlined and keep the player's choice in [`Self::feel`].
    #[must_use]
    pub const fn actor_distance(&self) -> render_api::EntityDistance {
        if self.outlines_actors {
            render_api::EntityDistance::FULL
        } else {
            self.feel.entity_distance
        }
    }

    #[must_use]
    /// Vanilla's mouse game sensitivity as left by every accepted sensitivity change.
    pub const fn game_sensitivity(&self) -> f32 {
        self.game_sensitivity.value()
    }

    #[must_use]
    /// Vanilla's controller game sensitivity, which it keeps apart from the mouse's.
    pub const fn gamepad_game_sensitivity(&self) -> f32 {
        self.gamepad_game_sensitivity.value()
    }

    /// Sets a frame-local presented heading offset without mutating player look.
    pub fn set_view_yaw_offset(&mut self, degrees: Option<f32>) {
        self.view_yaw_offset = degrees
            .filter(|v| v.is_finite() && (-180.0..=180.0).contains(v))
            .unwrap_or(0.0);
    }

    /// Whether a body-aligned first-person viewmodel belongs in the presented view.
    pub fn view_aligned(&self) -> bool {
        self.view_yaw_offset == 0.0
    }

    /// Turns only the presented orientation around world up, leaving the camera position intact.
    pub fn offset_view_rotation(&self, rotation: Quat) -> Quat {
        Quat::from_rotation_y(self.view_yaw_offset.to_radians()) * rotation
    }

    /// The player's own cycled perspective, before mod, freelook, rig, scripted and death
    /// overrides.
    #[must_use]
    pub const fn player_perspective(&self) -> PerspectiveMode {
        self.perspective
    }

    /// Selects a temporary ordinary view without changing the player's perspective cycle.
    pub fn set_mod_perspective(&mut self, view: Option<PerspectiveMode>) {
        self.mod_perspective = view;
    }

    /// Advances the configured first-person and third-person camera cycle.
    pub fn cycle_perspective(&mut self) {
        self.perspective = next_perspective(self.perspective);
    }

    /// Restores first person and releases freelook.
    pub fn reset_perspective(&mut self) {
        self.perspective = PerspectiveMode::FirstPerson;
        self.freelook = false;
        self.presented_view = None;
        self.death_rotation = None;
        self.mod_perspective = None;
        self.view_yaw_offset = 0.0;
        self.view_scale = [1.0, 1.0];
        self.view_tilt = None;
        self.hand_motion = HandMotion::default();
    }
}

#[must_use]
/// Follows the vanilla first/back/front perspective cycle.
pub const fn next_perspective(current: PerspectiveMode) -> PerspectiveMode {
    match current {
        PerspectiveMode::FirstPerson => PerspectiveMode::ThirdPersonBack,
        PerspectiveMode::ThirdPersonBack => PerspectiveMode::ThirdPersonFront,
        PerspectiveMode::ThirdPersonFront => PerspectiveMode::FirstPerson,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Camera settings accept both ends of the Video slider's FOV range.
    #[test]
    fn camera_accepts_shared_fov_bounds() {
        for degrees in [ui::MIN_FOV_DEGREES, ui::MAX_FOV_DEGREES] {
            let mut camera = CameraSettingsAuthority::default();
            let mut settings = UserSettings::default();
            settings.video.horizontal_fov_degrees = degrees as f32;
            camera.replace(1, &settings).unwrap();
            assert_eq!(camera.horizontal_fov_degrees(), degrees as f32);
        }
    }

    #[test]
    fn camera_authority_publishes_the_custom_item_model_preference() {
        let mut settings = UserSettings::default();
        settings.video.show_custom_item_models = false;
        let mut camera = CameraSettingsAuthority::default();
        camera.replace(1, &settings).unwrap();
        assert!(!camera.feel().show_custom_item_models);
    }

    #[test]
    fn pose_math_and_shadow_settings_can_change_during_a_session() {
        let mut settings = UserSettings::default();
        let mut camera = CameraSettingsAuthority::default();
        for generation in 1..=3 {
            let fast = generation == 2;
            settings.video.fast_math = fast;
            settings.video.entity_shadows = !fast;
            camera.replace(generation, &settings).unwrap();
            assert_eq!(camera.feel().fast_math, fast);
            assert_eq!(camera.feel().entity_shadows, !fast);
        }
    }

    #[test]
    fn camera_authority_publishes_the_entity_distance() {
        let mut settings = UserSettings::default();
        let mut camera = CameraSettingsAuthority::default();
        assert!(camera.feel().entity_distance.is_full());
        settings.video.entity_distance = render_api::EntityDistance::from_percent(50);
        camera.replace(1, &settings).unwrap();
        assert_eq!(
            camera.feel().entity_distance,
            settings.video.entity_distance
        );
        assert_eq!(camera.actor_distance(), settings.video.entity_distance);
    }

    /// Outlines lift the actor limit only while a mod may draw them, keeping the player's choice.
    #[test]
    fn mod_outlines_keep_actors_at_the_full_distance() {
        let mut settings = UserSettings::default();
        settings.video.entity_distance = render_api::EntityDistance::from_percent(50);
        let mut camera = CameraSettingsAuthority::default();
        camera.set_outlines_actors(true);
        camera.replace(1, &settings).unwrap();
        assert!(camera.actor_distance().is_full());
        assert_eq!(
            camera.feel().entity_distance,
            settings.video.entity_distance
        );
        camera.set_outlines_actors(false);
        assert_eq!(camera.actor_distance(), settings.video.entity_distance);
    }

    /// The server's restrictions end with its session; the player's settings do not.
    #[test]
    fn the_next_session_keeps_preferences_but_not_server_facts() {
        use session_scope::SessionScoped;
        let mut settings = UserSettings::default();
        settings.video.entity_distance = render_api::EntityDistance::from_percent(50);
        let mut camera = CameraSettingsAuthority::default();
        camera.replace(3, &settings).unwrap();
        camera.cycle_perspective();
        let perspective = camera.player_perspective();
        camera.set_freelook_denied(true);
        camera.set_death_view(Some(Quat::IDENTITY));
        camera.set_outlines_actors(true);

        let next = camera.next_session();
        assert!(!next.freelook_denied());
        assert!(!next.death_view());
        assert!(!next.outlines_actors());
        assert_eq!(next.generation(), 3);
        assert_eq!(next.player_perspective(), perspective);
        assert_eq!(next.feel(), camera.feel());
    }

    #[test]
    fn camera_authority_publishes_the_other_player_cosmetics_preference() {
        let mut settings = UserSettings::default();
        let mut camera = CameraSettingsAuthority::default();
        assert!(camera.feel().show_other_player_cosmetics);
        settings.video.show_other_player_cosmetics = false;
        camera.replace(1, &settings).unwrap();
        assert!(!camera.feel().show_other_player_cosmetics);
        settings.video.show_other_player_cosmetics = true;
        camera.replace(2, &settings).unwrap();
        assert!(camera.feel().show_other_player_cosmetics);
    }
}

#[cfg(test)]
mod perspective_tests {
    use super::*;

    /// Clearing the override reveals even a perspective cycled while it was held.
    #[test]
    fn temporary_perspective_preserves_player_choice() {
        let mut camera = CameraSettingsAuthority::default();
        camera.set_mod_perspective(Some(PerspectiveMode::ThirdPersonFront));
        assert_eq!(camera.perspective(), PerspectiveMode::ThirdPersonFront);
        camera.cycle_perspective();
        assert_eq!(camera.perspective(), PerspectiveMode::ThirdPersonFront);
        camera.set_mod_perspective(None);
        assert_eq!(camera.perspective(), PerspectiveMode::ThirdPersonBack);
    }

    /// The player's own perspective follows only their cycle, never a temporary override.
    #[test]
    fn player_perspective_ignores_overrides() {
        let mut camera = CameraSettingsAuthority::default();
        assert_eq!(camera.player_perspective(), PerspectiveMode::FirstPerson);
        camera.set_mod_perspective(Some(PerspectiveMode::ThirdPersonFront));
        assert_eq!(camera.player_perspective(), PerspectiveMode::FirstPerson);
        camera.cycle_perspective();
        assert_eq!(
            camera.player_perspective(),
            PerspectiveMode::ThirdPersonBack
        );
    }
}

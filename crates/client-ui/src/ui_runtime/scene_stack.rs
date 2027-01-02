//! The live scene stack: the screens up this frame, bottom first, each with the
//! settings its vanilla screen definition declares. Composition, gameplay input
//! and mouse capture all read this one stack.

pub(in crate::ui_runtime) mod construction;

use std::{collections::HashMap, sync::Arc};

use json_ui::{Catalog, Context, SceneStack, ScreenSettings};

use super::UiRuntime;
use super::presentation::forms::scene_policy::MenuScene;
use launcher::menu::MenuScreen;

const BED_SCREEN: &str = "bed.in_bed_screen";
const SERVER_FORM_SCREEN: &str = "server_form.third_party_server_screen";

/// User-selected distance for entity-backed storage screens.
const ENTITY_STORAGE_CLOSE_DISTANCE: f64 = 11.5;

/// A screen the host can have up.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Scene {
    /// The world and its in-world overlays: vanilla's in-game play screen.
    Gameplay,
    /// The crosshair overlay, drawn while gameplay owns input.
    Crosshair,
    Hud,
    Bed,
    Container,
    Chat,
    Emote,
    /// Vanilla's list of the local player's active effects.
    MobEffects,
    Loading,
    /// Client-owned cover while an in-session global resource-pack replacement publishes.
    ResourcePackLoading,
    SignEditor,
    CommandBlock,
    ServerForm,
    /// A script form shown through data-driven UI.
    DataDriven,
    Menu(MenuScreen),
    /// The server settings form, which opens over the settings menu.
    ServerSettingsForm,
    Credits,
}

impl Scene {
    /// Whether this scene's screen draws only from revisioned inputs and the frame clock, so a
    /// frame of such scenes may repeat without being built. Other screens are built every frame.
    pub const fn repeats_from_inputs(self) -> bool {
        match self {
            Self::Gameplay
            | Self::Crosshair
            | Self::Hud
            | Self::ServerForm
            | Self::Container
            | Self::Chat
            | Self::Menu(MenuScreen::Home | MenuScreen::Pause | MenuScreen::Settings) => true,
            Self::Bed
            | Self::Emote
            | Self::MobEffects
            | Self::Loading
            | Self::ResourcePackLoading
            | Self::SignEditor
            | Self::CommandBlock
            | Self::DataDriven
            | Self::Menu(_)
            | Self::ServerSettingsForm
            | Self::Credits => false,
        }
    }

    /// Whether a touchscreen reaches this scene only through an emulated mouse pointer.
    /// Gameplay and its overlays take touch controls; menus and chat read touches themselves.
    pub const fn reads_only_pointer(self) -> bool {
        match self {
            Self::Bed
            | Self::Container
            | Self::Emote
            | Self::MobEffects
            | Self::ResourcePackLoading
            | Self::SignEditor
            | Self::CommandBlock
            | Self::ServerForm
            | Self::DataDriven
            | Self::ServerSettingsForm
            | Self::Credits => true,
            Self::Gameplay
            | Self::Crosshair
            | Self::Hud
            | Self::Chat
            | Self::Loading
            | Self::Menu(_) => false,
        }
    }

    /// Whether this scene's screen plays the entrance its pack declares. Those that do not either
    /// stay drawn under other screens, so they never enter again, or have not been compared.
    pub const fn plays_entrance(self) -> bool {
        match self {
            Self::Container | Self::SignEditor | Self::CommandBlock => true,
            Self::Gameplay
            | Self::Crosshair
            | Self::Hud
            | Self::Bed
            | Self::Chat
            | Self::Emote
            | Self::MobEffects
            | Self::Loading
            | Self::ResourcePackLoading
            | Self::ServerForm
            | Self::DataDriven
            | Self::Menu(_)
            | Self::ServerSettingsForm
            | Self::Credits => false,
        }
    }

    /// This scene's place in the stack, bottom first, which [`UiRuntime::scenes`] visits in order.
    pub const fn layer(self) -> u8 {
        match self {
            Self::Gameplay => 0,
            Self::Crosshair => 1,
            Self::Hud => 2,
            Self::Bed => 3,
            Self::Container => 4,
            Self::Chat => 5,
            Self::Emote => 6,
            Self::MobEffects => 7,
            Self::Loading => 8,
            Self::SignEditor => 9,
            Self::CommandBlock => 10,
            Self::ServerForm => 11,
            Self::DataDriven => 12,
            Self::Menu(_) => 13,
            Self::ServerSettingsForm => 14,
            Self::Credits => 15,
            Self::ResourcePackLoading => 16,
        }
    }

    /// Whether both draw one vanilla screen (menu tabs share theirs).
    fn same_screen(self, other: Self) -> bool {
        use launcher::menu::flow::menu_reference;
        match (self, other) {
            (Self::Menu(a), Self::Menu(b)) => {
                a == b || menu_reference(a).is_some_and(|r| menu_reference(b) == Some(r))
            }
            _ => self == other,
        }
    }
}

/// What the host shows beyond [`UiRuntime`]'s own state.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct SceneHost {
    /// The visible menu screen.
    pub menu: Option<MenuScreen>,
    /// The menu opened over the session's world (pause, death) rather than the launcher's.
    pub over_world: bool,
    /// The built-in shader comparison temporarily owns the Settings surface.
    pub shader_comparison: bool,
    /// The world-loading cover's stage, while it is up.
    pub loading: Option<ui::LoadingStage>,
}

impl SceneHost {
    /// Captures launcher visibility and the UI loading cover at the current frame point.
    pub fn of(menu: Option<&dyn MenuScene>, runtime: &UiRuntime) -> Self {
        Self {
            menu: menu.and_then(MenuScene::scene),
            over_world: menu.is_none_or(MenuScene::over_world),
            shader_comparison: menu.is_some_and(MenuScene::shader_comparison_open),
            loading: runtime.loading_screen,
        }
    }
}

/// The settings of every screen the host can push, from the live catalog.
#[derive(Clone, Debug, Default)]
pub struct ScreenSettingsTable(HashMap<&'static str, ScreenSettings>);

impl ScreenSettingsTable {
    pub fn resolve(
        catalog: &Catalog,
        context: &Context,
        references: impl IntoIterator<Item = &'static str>,
    ) -> Self {
        Self(
            references
                .into_iter()
                .filter_map(|reference| {
                    json_ui::screen_settings(reference, catalog, context)
                        .map(|settings| (reference, settings))
                })
                .collect(),
        )
    }

    /// Settings of every [`Self::host_references`] screen `catalog` defines.
    pub fn for_catalog(catalog: &Catalog, context: &Context) -> Self {
        Self::resolve(catalog, context, Self::host_references())
    }

    pub fn get(&self, reference: &str) -> Option<ScreenSettings> {
        self.0.get(reference).copied()
    }

    /// Every screen reference a [`Scene`] can resolve to.
    pub fn host_references() -> impl Iterator<Item = &'static str> {
        json_ui::ENGINE_SCREENS
            .iter()
            .copied()
            .chain([BED_SCREEN, SERVER_FORM_SCREEN])
            .chain(super::presentation::forms::host_screen_references())
    }
}

impl UiRuntime {
    /// Closes an entity-backed storage window beyond the configured distance from its owner.
    pub fn close_distant_entity_storage(
        &mut self,
        player: &mut player_state::PlayerState,
        player_position: [f64; 3],
        entity_position: Option<[f32; 3]>,
    ) {
        let ledger = player.inventory.ledger();
        if !self.inventory_open()
            || ledger.window_kind() != Some(protocol::WindowKind::Storage)
            || ledger.window_actor().is_none()
        {
            return;
        }
        let Some(entity_position) = entity_position else {
            return;
        };
        let distance_squared: f64 = player_position
            .into_iter()
            .zip(entity_position)
            .map(|(player, entity)| (player - f64::from(entity)).powi(2))
            .sum();
        if distance_squared > ENTITY_STORAGE_CLOSE_DISTANCE.powi(2) {
            self.close_inventory(player);
        }
    }

    #[cfg(test)]
    pub fn set_screen_settings(&mut self, table: Arc<ScreenSettingsTable>) {
        self.screen_settings = table;
    }

    /// Takes this frame's loading cover and the presentation catalog's settings.
    pub fn observe_presentation(
        &mut self,
        loading: Option<ui::LoadingStage>,
        table: Arc<ScreenSettingsTable>,
    ) -> bool {
        let mut changed = std::mem::replace(&mut self.loading_screen, loading) != loading;
        if !Arc::ptr_eq(&table, &self.screen_settings) {
            self.screen_settings = table;
            changed = true;
        }
        changed
    }

    /// The screens up this frame, bottom first.
    pub fn scenes(
        &self,
        player_runtime: &player_state::PlayerState,
        host: SceneHost,
    ) -> SceneStack<Scene> {
        self.scenes_in(player_runtime, host, &self.screen_settings)
    }

    /// [`Self::scenes`] with `table`'s settings, for a caller holding a newer catalog's.
    pub fn scenes_in(
        &self,
        player_runtime: &player_state::PlayerState,
        host: SceneHost,
        table: &ScreenSettingsTable,
    ) -> SceneStack<Scene> {
        let mut stack = SceneStack::default();
        self.visit_scenes_in(player_runtime, host, table, |key, settings| {
            stack.push(key, settings)
        });
        stack
    }

    /// Whether gameplay (attack, use, movement, look) receives input: no scene
    /// above it absorbs input. Before a world, the game takes what nothing absorbs.
    pub fn gameplay_input(
        &self,
        player_runtime: &player_state::PlayerState,
        menu: Option<&dyn MenuScene>,
    ) -> bool {
        let mut receives = true;
        self.visit_scenes_in(
            player_runtime,
            SceneHost::of(menu, self),
            &self.screen_settings,
            |scene, settings| {
                // Visit bottom to top. Only screens above gameplay can take its input.
                receives = scene == Scene::Gameplay || (receives && !settings.absorbs_input);
            },
        );
        receives
    }

    /// The scene that takes keyboard and pointer input: the top of the stack. Gameplay stands for
    /// its overlays, and for a stack with nothing up.
    pub fn input_scene(
        &self,
        player_runtime: &player_state::PlayerState,
        host: SceneHost,
    ) -> Scene {
        let mut top = Scene::Gameplay;
        self.visit_scenes_in(
            player_runtime,
            host,
            &ScreenSettingsTable::default(),
            |scene, _| top = scene,
        );
        top
    }

    /// Whether a screen other than `own` is up over the world, whatever its pack input policy:
    /// any scene the stack pushes above gameplay and its HUD overlays, launcher menus aside.
    /// Shortcuts that open a screen, and command macros, check it so screens never open
    /// over one another.
    pub fn screen_open_besides(
        &self,
        player_runtime: &player_state::PlayerState,
        own: Option<Scene>,
    ) -> bool {
        let mut open = false;
        let table = ScreenSettingsTable::default();
        self.visit_scenes_in(
            player_runtime,
            SceneHost::of(None, self),
            &table,
            |scene, _| {
                open |= !matches!(scene, Scene::Gameplay | Scene::Crosshair | Scene::Hud)
                    && Some(scene) != own;
            },
        );
        open
    }

    /// Whether the top scene is one a touchscreen drives through the mouse pointer.
    pub fn top_scene_reads_only_pointer(
        &self,
        player_runtime: &player_state::PlayerState,
        menu: Option<&dyn MenuScene>,
    ) -> bool {
        self.scenes(player_runtime, SceneHost::of(menu, self))
            .top()
            .is_some_and(|scene| scene.key.reads_only_pointer())
    }

    /// Whether the top scene captures the mouse;
    /// with nothing up, the game underneath does.
    pub fn steals_mouse(
        &self,
        player_runtime: &player_state::PlayerState,
        menu: Option<&dyn MenuScene>,
    ) -> bool {
        self.scenes(player_runtime, SceneHost::of(menu, self))
            .top()
            .is_none_or(|scene| scene.settings.should_steal_mouse)
    }

    /// Whether the top scene shows a menu, as its screen definition or host policy declares.
    pub fn shows_menu(&self, player_runtime: &player_state::PlayerState, host: SceneHost) -> bool {
        self.scenes(player_runtime, host)
            .top()
            .is_some_and(|scene| scene.settings.is_showing_menu)
    }

    /// Whether an open container screen counts as a menu. Vanilla answers a server form busy
    /// while the top screen shows a menu, which every screen does unless its definition sets
    /// `is_showing_menu` false, as server packs may for menus built from containers.
    pub(super) fn container_shows_menu(&self, player_runtime: &player_state::PlayerState) -> bool {
        self.inventory_open()
            && crate::ui_runtime::presentation::forms::container_screen_reference(
                player_runtime,
                self,
            )
            .and_then(|reference| self.screen_settings.get(reference))
            .unwrap_or_default()
            .is_showing_menu
    }

    /// Whether the command block editor, open or asked for earlier in the server's order, counts
    /// as a menu, by the same rule as a container.
    pub(super) fn command_block_shows_menu(&self) -> bool {
        (self.command_block().is_open() || self.command_block().requested())
            && self
                .screen_settings
                .get(ui_screens::command_block_screen::COMMAND_BLOCK_SCREEN)
                .unwrap_or_default()
                .is_showing_menu
    }

    pub fn note_player_hurt(&mut self) {
        self.session.hurt_pending = true;
    }
}

/// When each scene's screen last entered, as the event clocks its transition
/// fades read: `screen.entrance_push` when pushed, `screen.entrance_pop` when
/// the scene above it leaves.
#[derive(Debug, Default)]
pub struct SceneClocks {
    previous: Vec<Scene>,
    entered: Vec<(Scene, &'static str, f64)>,
    started: bool, // the first frame's scenes appear without a transition
}

impl SceneClocks {
    /// Notes `stack` (bottom first) as this frame's scenes, at `now` seconds, which is read only
    /// when a screen enters.
    pub fn observe(&mut self, stack: &[Scene], now: impl Fn() -> f64) {
        if !std::mem::replace(&mut self.started, true) {
            self.previous.clear();
            self.previous.extend_from_slice(stack);
            return;
        }
        for (index, scene) in stack.iter().enumerate() {
            let event = match self
                .previous
                .iter()
                .position(|open| open.same_screen(*scene))
            {
                None => "screen.entrance_push",
                Some(was) if index + 1 == stack.len() && was + 1 != self.previous.len() => {
                    "screen.entrance_pop"
                }
                Some(_) => continue,
            };
            self.entered
                .retain(|(open, name, _)| !(open.same_screen(*scene) && *name == event));
            self.entered.push((*scene, event, now()));
        }
        self.entered.retain_mut(|(open, _, _)| {
            match stack.iter().find(|scene| scene.same_screen(*open)) {
                Some(scene) => {
                    *open = *scene;
                    true
                }
                None => false,
            }
        });
        self.previous.clear();
        self.previous.extend_from_slice(stack);
    }

    /// The event clocks `scene`'s screen reads this frame.
    pub fn clocks(&self, scene: Scene) -> std::collections::BTreeMap<String, f64> {
        self.entered
            .iter()
            .filter(|(open, _, _)| *open == scene)
            .map(|(_, event, at)| ((*event).to_owned(), *at))
            .collect()
    }
}

fn form_screen(entry: &super::ServerFormEntry) -> &'static str {
    match entry.model {
        protocol::ServerFormModel::NpcDialogue(_) => ui_screens::npc::NPC_SCREEN,
        _ => SERVER_FORM_SCREEN,
    }
}

impl UiRuntime {
    /// Whether damage waits for [`Self::close_scenes_on_player_hurt`].
    pub const fn hurt_pending(&self) -> bool {
        self.session.hurt_pending
    }

    /// Closes eligible top scenes when the player is hurt. Chat and containers stay open.
    pub fn close_scenes_on_player_hurt(
        &mut self,
        player_runtime: &mut player_state::PlayerState,
        menu: Option<&dyn MenuScene>,
    ) {
        if !std::mem::take(&mut self.session.hurt_pending) {
            return;
        }
        let host = SceneHost::of(menu, self);
        match self.scenes(player_runtime, host).closes_on_hurt() {
            Some(Scene::SignEditor) => self.sign_editor_mut().close_on_hurt(),
            Some(Scene::MobEffects) => self.close_mob_effect_screen(),
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests;

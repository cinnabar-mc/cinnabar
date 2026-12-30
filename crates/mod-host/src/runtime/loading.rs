//! Component admission and replacement under the current drawing session authority.
use super::*;
use crate::execution::CompileWorkers;
use wasmtime::{
    Engine,
    component::{Component, HasSelf, Linker, types::ComponentItem},
};

#[cfg(test)]
mod tests;

/// Links every ordinary import, and those shared with a component's packet instance.
fn linker(engine: &Engine) -> Result<Linker<State>> {
    let mut linker = Linker::new(engine);
    HandledPlayerMod::add_to_linker::<_, HasSelf<_>>(&mut linker, |state: &mut State| state)?;
    super::player_state::local_facts::link(&mut linker)?;
    crate::packet_mod::link_imports(&mut linker)?;
    Ok(linker)
}

impl Instance {
    /// Clears world-scoped observations and output while preserving guest memory and HUD.
    pub(crate) fn clear_drawing_world(&mut self) {
        self.cancel_continuation();
        let state = self.store.data_mut();
        state.clear_world_output();
        state.terrain.clear_world();
        state.player_state.revoke();
        state.snapshot = None;
        state.gameplay_facts = Default::default();
        state.controls.begin_frame();
        state.touch.restart_guest();
        state.pressed = false;
        state.events.modifiers = Default::default();
    }

    /// Revokes previously published drawing and installs the current admission ceiling.
    pub(crate) fn bind_drawing_policy(
        &mut self,
        grants: ModGrants,
        session: mod_api::drawing::DrawingSession,
    ) {
        self.cancel_continuation();
        let state = self.store.data_mut();
        state.render.revoke();
        state.grants = grants;
        state.drawing_policy = Some(session);
        state
            .render
            .retained
            .bind_session(session.connection, session.dimension);
        let mut effective = session;
        effective.permissions = state.grants.drawing_permissions();
        state.render.masks.bind(effective);
    }

    /// Reads committed and in-flight actor references for native liveness reconciliation.
    pub(crate) fn drawing_entity_keys(
        &self,
    ) -> impl Iterator<Item = mod_render::retained::EntityKey> + '_ {
        self.store.data().drawing_entity_keys()
    }

    /// Reconciles native actor lifetime changes outside guest callback transactions.
    pub(crate) fn update_drawing_entities(
        &mut self,
        candidates: Vec<mod_render::retained::EntityKey>,
        despawned: &[mod_render::retained::EntityKey],
    ) -> Result<(), mod_render::retained::DrawError> {
        self.store
            .data_mut()
            .render
            .update_entities(candidates, despawned)
    }

    /// Returns current effective grants rather than the retained loader consent.
    pub(crate) fn grants(&self) -> &ModGrants {
        &self.store.data().grants
    }

    /// Compiles a component and checks its imports and callbacks without running guest code.
    pub(crate) fn check(engine: &Engine, workers: CompileWorkers, bytes: &[u8]) -> Result<()> {
        let component =
            workers.compile(engine, bytes, |engine, bytes| Component::new(engine, bytes))?;
        let mut linker = linker(engine)?;
        super::legacy_input::link(engine, &component, &mut linker)?;
        exports::Exports::check(&linker.instantiate_pre(&component)?)
    }

    /// Initializes a candidate store without changing the published instance. An `extension`
    /// component's instantiation and `init` share `FRAME_FUEL`; a `player-mod` component's
    /// `init`, which may read the whole session, gets `LOAD_FUEL`.
    #[cfg(test)]
    pub(crate) fn new(
        engine: &Engine,
        bytes: &[u8],
        grants: ModGrants,
        settings: String,
        declared: Declared,
        panel_bundle: Option<Arc<ui::mod_panel::ValidPanelBundle>>,
    ) -> Result<Self> {
        let component = Component::new(engine, bytes)?;
        Self::new_with_drawing_policy(
            engine,
            &component,
            grants,
            settings,
            declared,
            panel_bundle,
            None,
        )
    }

    /// Installs session limits before instantiation and init can call any import.
    pub(crate) fn new_with_drawing_policy(
        engine: &Engine,
        component: &Component,
        grants: ModGrants,
        settings: String,
        declared: Declared,
        panel_bundle: Option<Arc<ui::mod_panel::ValidPanelBundle>>,
        policy: Option<mod_api::drawing::DrawingSession>,
    ) -> Result<Self> {
        let state = Self::initial_state(grants, settings, declared, panel_bundle, policy);
        Self::from_component(engine, component, state)
    }

    /// Prepares host state before a fresh or replacement guest can observe its panel.
    fn initial_state(
        grants: ModGrants,
        settings: String,
        declared: Declared,
        panel_bundle: Option<Arc<ui::mod_panel::ValidPanelBundle>>,
        policy: Option<mod_api::drawing::DrawingSession>,
    ) -> State {
        let grants = policy.map_or_else(
            || grants.clone(),
            |session| grants.for_drawing_session(session),
        );
        let mut state = State::new(grants, settings, declared);
        state.drawing_policy = policy;
        if let Some(mut session) = policy {
            state
                .render
                .retained
                .bind_session(session.connection, session.dimension);
            session.permissions = state.grants.drawing_permissions();
            state.render.masks.bind(session);
        }
        state.controls.bundle = panel_bundle.filter(|_| state.grants.controls);
        state
    }

    /// Links the guest after applying admission and world lifetime rules.
    fn from_component(engine: &Engine, component: &Component, state: State) -> Result<Self> {
        let mut linker = linker(engine)?;
        super::legacy_input::link(engine, component, &mut linker)?;
        let pre = linker.instantiate_pre(component)?;
        exports::Exports::check(&pre)?;
        Self::instantiate(pre, state)
    }

    /// Initializes a fresh store from admitted code and caller-selected host state.
    pub(super) fn instantiate(
        pre: wasmtime::component::InstancePre<State>,
        state: State,
    ) -> Result<Self> {
        let mut store = Store::new(pre.engine(), state);
        let (exports, last_fuel) = Self::initialize(&pre, &mut store)?;
        let engine = pre.engine();
        let mut actor_imports = crate::module_observations::ActorImports::default();
        for (name, item) in pre.component().component_type().imports(engine) {
            if name.split('@').next() == Some("cinnabar:extension/player-state")
                && let wasmtime::component::types::ComponentItem::ComponentInstance(instance) = item
            {
                actor_imports.equipment |= instance
                    .get_export(engine, "read-actor-equipment")
                    .is_some();
                actor_imports.effects |=
                    instance.get_export(engine, "read-actor-effects").is_some();
            }
        }
        Ok(Self {
            actor_imports,
            store: suspension::InstanceStore::new(store),
            pre,
            exports,
            status: InstanceStatus::Running,
            last_fuel,
            callback_budget: None,
            frame_owner: crate::FrameOwner::new(),
            filter_identity: super::action_filter::next_identity(),
            consecutive_frame_overruns: 0,
            handler_error: None,
            world_entry: Default::default(),
            continuation: None,
            ui_generation: 0,
        })
    }

    /// Initializes admitted code with fresh controls, keeping the store available on failure.
    pub(super) fn initialize(
        pre: &wasmtime::component::InstancePre<State>,
        store: &mut Store<State>,
    ) -> Result<(exports::Exports, u64)> {
        // Fresh memory starts from admitted controls, without edits owned by the old guest.
        let state = store.data_mut();
        state.events.imports_cells = pre.component().component_type().imports(pre.engine()).any(|(name, item)| {
            name.starts_with("cinnabar:extension/screen@")
                && matches!(item, wasmtime::component::types::ComponentItem::ComponentInstance(instance)
                    if instance.get_export(pre.engine(), "cells").is_some())
        });
        state.player_state.imports_bones = pre
            .component()
            .component_type()
            .imports(pre.engine())
            .any(|(name, item)| {
                name.split('@').next() == Some("cinnabar:extension/player-state")
                    && matches!(item, ComponentItem::ComponentInstance(instance)
                        if instance.get_export(pre.engine(), "read-actor-bones").is_some())
            });
        state.imports_clock = pre
            .component()
            .component_type()
            .imports(pre.engine())
            .any(|(name, _)| name.split('@').next() == Some("cinnabar:extension/clock"));
        state.controls.restore_bundle_panel();
        state.controls.finish_text_frame(false);
        state.controls.layout = None;
        state.controls.press = None;
        state.touch.restart_guest();
        store.limiter(|state| &mut state.limits);
        store.data_mut().packet_link.restart_guest();
        store.data_mut().begin_callback();
        let initial = FRAME_FUEL;
        crate::execution::arm(store, initial, true)?;
        let instance = if pre.engine().is_async() {
            crate::execution::complete(pre.instantiate_async(&mut *store))?
        } else {
            pre.instantiate(&mut *store)?
        };
        let (init, exports) = exports::Exports::find(store, &instance)?;
        anyhow::ensure!(
            pre.engine().is_async() || exports.requires_synchronous_frames(),
            "resumable component needs an asynchronous store"
        );
        let instantiated = initial - store.get_fuel().unwrap_or(0).min(initial);
        let mut armed = initial;
        if exports.loads_session() {
            armed = LOAD_FUEL;
            crate::execution::arm(store, armed, true)?;
        }
        exports::call_finished(&init, store, ())?;
        store.data_mut().world.prepare_init_commit();
        store.data_mut().presentation.hold_gui_scale();
        commit(store);
        let last_fuel = armed - store.get_fuel().unwrap_or(0).min(armed)
            + if exports.loads_session() {
                instantiated
            } else {
                0
            };
        Ok((exports, last_fuel))
    }

    /// Initializes a replacement through the bounded loading lane with its full guest limits.
    pub(crate) fn replacement(
        &self,
        engine: &Engine,
        component: &Component,
        grants: ModGrants,
        settings: String,
        declared: Declared,
        panel_bundle: Option<Arc<ui::mod_panel::ValidPanelBundle>>,
    ) -> Result<Self> {
        let budget = self.callback_budget.clone();
        if let Some(budget) = &budget {
            anyhow::ensure!(
                budget.reserve(LOAD_FUEL).is_some(),
                "loading callback deferred"
            );
        }
        let timing = self.callback_timing();
        let previous = self.store.data();
        let mut state = Self::initial_state(
            grants,
            settings,
            declared,
            panel_bundle,
            previous.drawing_policy,
        );
        // Reloading code cannot re-admit the bundle's references into a different world.
        state.controls.bundle_world_ended = previous.controls.bundle_world_ended;
        let candidate = Self::from_component(engine, component, state);
        self.charge_callback_time(timing);
        let mut candidate = candidate?;
        candidate.callback_budget = budget;
        candidate.world_entry = self.world_entry;
        candidate.store.data_mut().exclusive = self.store.data().exclusive.clone();
        if candidate.reads_cells() {
            candidate.set_cells(self.store.data().events.cells.clone());
        }
        candidate.set_text_measure(self.store.data().hud.text.clone());
        candidate.set_server_policy(Arc::clone(self.server_policy()));
        candidate.set_file_lane(self.file_lane().clone());
        Ok(candidate)
    }

    /// Defers an on-frame hot reload when earlier callbacks have consumed the allowance.
    pub(crate) fn can_reload(&self) -> bool {
        self.callback_budget
            .as_ref()
            .is_none_or(|budget| budget.can_load())
    }
}

//! Scripted local-world requests share the launcher's worker and its routed join.

use bridge::{Backend, GameMode};
use developer_control::{
    protocol::{LocalWorldAction as Action, WorldGameMode, WorldPackKind, WorldSeed},
    server::Reply,
};
use launcher::local_worlds::{
    Event, Input, Screen,
    form::CreateForm,
    options::{Storage, WorldOption},
    packs::{PackKind, WorldPack, WorldPacks},
    world::{Generator, World},
};
use launcher_host::local_worlds::{CoreRoute, Manager, WorldError};
use serde_json::{Value, json};

use super::LocalWorlds;

impl LocalWorlds {
    /// Queues disk work in menu order. Opening goes through the menu's route and readiness checks.
    pub fn control(&mut self, action: Action, reply: Reply) {
        if self.client.is_none() {
            reply.send(Err("local worlds are not attached yet".into()));
            return;
        }
        match action {
            Action::Open { id } => {
                // A preceding create publishes its menu event before answering the caller.
                self.pump();
                reply.send(self.open_for_control(&id));
            }
            Action::AcceptEula if self.menu.screen() == Screen::Eula && !self.menu.busy() => {
                self.input(Input::AcceptEula);
                reply.send(Ok(json!({"accepting_eula": true})));
            }
            Action::AcceptEula => reply.send(Err("no Minecraft EULA prompt".into())),
            Action::Close => {
                if matches!(
                    self.menu.screen(),
                    Screen::Opening | Screen::Eula | Screen::BackendPrompt | Screen::Error
                ) {
                    self.input(Input::Back);
                    reply.send(Ok(json!({"closing": true})));
                } else {
                    reply.send(Err("no local world is opening or joined".into()));
                }
            }
            Action::Create { .. } | Action::Delete { .. } | Action::Import { .. }
                if self.menu.busy() || self.menu.screen() != Screen::List =>
            {
                reply.send(Err(
                    "wait for the local world list before changing saves".into()
                ));
            }
            _ => {
                let request = Request {
                    action,
                    reply,
                    screen: self.menu.screen(),
                    error: self.menu.error().map(str::to_owned),
                };
                if let Some(client) = &self.client {
                    client.control(request);
                }
            }
        }
    }

    /// Selects by stable id, never by a stale list position or a potentially duplicate name.
    fn open_for_control(&mut self, id: &str) -> Result<Value, String> {
        if self.menu.busy() || self.menu.screen() != Screen::List {
            return Err("wait for the local world list before opening a save".into());
        }
        let index = self
            .menu
            .worlds()
            .iter()
            .position(|world| world.id == id)
            .ok_or("world not found")?;
        self.input(Input::Select(index));
        self.input(Input::Play);
        Ok(json!({"opening": id}))
    }
}

/// One worker request, with the launcher's current prompt or failure for status queries.
pub(super) struct Request {
    action: Action,
    reply: Reply,
    screen: Screen,
    error: Option<String>,
}

impl Request {
    /// Publishes changes to the menu before returning an id that a subsequent open can use.
    pub(super) fn run(
        self,
        manager: &Manager,
        route: &CoreRoute,
        cancelled: &(dyn Fn() -> bool + Sync),
        publish: impl FnOnce(Event),
    ) {
        let result = if cancelled() {
            Err(WorldError::Cancelled)
        } else {
            self.execute(manager, route, cancelled, publish)
        };
        self.reply
            .send(result.map_err(|error| error.public_message()));
    }

    /// Uses only the attached manager, including its in-use checks and archive validation.
    fn execute(
        &self,
        manager: &Manager,
        route: &CoreRoute,
        cancelled: &(dyn Fn() -> bool + Sync),
        publish: impl FnOnce(Event),
    ) -> Result<Value, WorldError> {
        match &self.action {
            Action::List => {
                let worlds = manager.list()?;
                let status = route.status(manager);
                let setup = status.setup.map(|setup| {
                    json!({
                        "state": format!("{:?}", setup.state), "runtime": setup.runtime,
                        "eula_accepted": setup.eula_accepted, "error": setup.error,
                    })
                });
                Ok(json!({
                    "worlds": worlds.iter().map(summary).collect::<Vec<_>>(),
                    "available_experiments": experiments().map(|(_, key)| key).collect::<Vec<_>>(),
                    "screen": format!("{:?}", self.screen),
                    "state": status.state, "world_id": status.world_id,
                    "error": self.error.as_ref().or(status.error.as_ref()), "setup": setup,
                }))
            }
            Action::Create {
                name,
                gamemode,
                seed,
                flat,
                cheats,
                experiments: requested,
            } => {
                let mut form = CreateForm {
                    name: name.clone(),
                    backend: Backend::Bds,
                    game_mode: match gamemode {
                        WorldGameMode::Survival => GameMode::Survival,
                        WorldGameMode::Creative => GameMode::Creative,
                        WorldGameMode::Adventure => GameMode::Adventure,
                    },
                    seed_text: match seed {
                        Some(WorldSeed::Number(number)) => number.to_string(),
                        Some(WorldSeed::Text(text)) => text.clone(),
                        None => String::new(),
                    },
                    generator: if *flat {
                        Generator::Flat
                    } else {
                        Generator::Normal
                    },
                    ..Default::default()
                };
                form.options.set(WorldOption::Multiplayer, 0);
                form.options
                    .restore_cheats(cheats.unwrap_or(form.game_mode == GameMode::Creative));
                for name in requested {
                    let option = experiments()
                        .find(|(option, key)| *key == name || json!(option) == name.as_str())
                        .ok_or_else(|| WorldError::Invalid(format!("unknown experiment {name}")))?;
                    form.options.set(option.0, 1);
                }
                let new = form
                    .build()
                    .map_err(|error| WorldError::Invalid(error.message().into()))?;
                let world = manager.create(&new)?;
                let result = summary(&world);
                publish(Event::Created(world));
                Ok(result)
            }
            Action::Import { id, kind, path } => {
                if !resource_pack::is_pack_import_path(path) {
                    return Err(WorldError::Rejected("expected a pack archive".into()));
                }
                let kind = match kind {
                    WorldPackKind::Resource => PackKind::Resource,
                    WorldPackKind::Behaviour => PackKind::Behaviour,
                };
                let packs = manager.add_pack(id, kind, path, cancelled)?;
                Ok(pack_report(id, &packs))
            }
            Action::Inspect { id } => Ok(pack_report(id, &manager.packs(id)?)),
            Action::Delete { id } => {
                manager.delete(id)?;
                publish(Event::Deleted(id.clone()));
                Ok(json!({"deleted": id}))
            }
            Action::Open { .. } | Action::AcceptEula | Action::Close => unreachable!("menu action"),
        }
    }
}

/// The launcher's supported experiment switches and their saved level keys.
fn experiments() -> impl Iterator<Item = (WorldOption, &'static str)> {
    WorldOption::ALL
        .iter()
        .filter_map(|&option| match option.definition().storage {
            Storage::Experiment(key) => Some((option, key)),
            _ => None,
        })
}

/// The settings that can be checked before starting BDS.
fn summary(world: &World) -> Value {
    let enabled =
        experiments().filter_map(|(option, key)| world.options.enabled(option).then_some(key));
    json!({
        "id": world.id, "name": world.name, "backend": world.backend,
        "gamemode": world.game_mode, "seed": world.seed, "flat": world.generator == Generator::Flat,
        "cheats": world.options.enabled(WorldOption::ActivateCheats),
        "experiments": enabled.collect::<Vec<_>>(), "options_unavailable": world.options_unavailable,
    })
}

/// Preserves the launcher's priority order, missing dependencies and script diagnostics.
fn pack_report(id: &str, packs: &WorldPacks) -> Value {
    let row = |pack: &WorldPack| {
        json!({
            "id": pack.id, "version": pack.version_text(), "name": pack.name,
            "description": pack.description, "external": pack.external,
        })
    };
    json!({
        "id": id, "needs_beta_apis": packs.needs_beta_apis,
        "behaviour": packs.behaviour.iter().map(row).collect::<Vec<_>>(),
        "resource": packs.resource.iter().map(row).collect::<Vec<_>>(),
    })
}

#[cfg(test)]
mod tests;

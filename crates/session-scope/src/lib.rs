//! Resources that restart with each session, and the one call that restarts them.
#![forbid(unsafe_code)]

use bevy::{
    ecs::{
        component::{ComponentId, Mutable},
        world::{FromWorld, World},
    },
    prelude::{App, Resource},
};
use std::collections::BTreeMap;

#[cfg(test)]
mod tests;

/// A resource whose content belongs to one session. No system that ends a session may write one:
/// the reset is deferred, so it would erase what that system wrote for the next session.
pub trait SessionScoped: Resource<Mutability = Mutable> + Sized {
    /// The value the next session starts with, naming only what outlives a session. The rest stays
    /// in `self`, which is freed off the frame.
    fn next_session(&mut self) -> Self;
}

/// A resource whose content is never one session's data.
pub trait ProcessScoped: Resource {}

type Restart = fn(&mut World) -> Option<Box<dyn Send>>;

/// Every session resource's restart, keyed so that registering one twice restarts it once.
#[derive(Resource, Default)]
struct Hooks(BTreeMap<ComponentId, Restart>);

/// Installs session resources.
pub trait SessionScopeExt {
    /// Installs `T` unless it is present, and restarts it with every session.
    fn init_session_resource<T: SessionScoped + FromWorld>(&mut self) -> &mut Self;
    /// Installs `value`, replacing any present, and restarts it with every session.
    fn insert_session_resource<T: SessionScoped>(&mut self, value: T) -> &mut Self;
}

impl SessionScopeExt for World {
    fn init_session_resource<T: SessionScoped + FromWorld>(&mut self) -> &mut Self {
        self.init_resource::<T>();
        register::<T>(self);
        self
    }

    fn insert_session_resource<T: SessionScoped>(&mut self, value: T) -> &mut Self {
        self.insert_resource(value);
        register::<T>(self);
        self
    }
}

impl SessionScopeExt for App {
    fn init_session_resource<T: SessionScoped + FromWorld>(&mut self) -> &mut Self {
        self.world_mut().init_session_resource::<T>();
        self
    }

    fn insert_session_resource<T: SessionScoped>(&mut self, value: T) -> &mut Self {
        self.world_mut().insert_session_resource(value);
        self
    }
}

fn register<T: SessionScoped>(world: &mut World) {
    let id = world.register_component::<T>();
    world
        .get_resource_or_init::<Hooks>()
        .0
        .insert(id, restart::<T>);
}

/// Swaps in `T`'s next session and returns the ended value, or nothing while `T` is absent.
fn restart<T: SessionScoped>(world: &mut World) -> Option<Box<dyn Send>> {
    let mut current = world.get_resource_mut::<T>()?;
    let next = current.next_session();
    Some(Box::new(std::mem::replace(&mut *current, next)))
}

/// Restarts every registered resource and returns the ended values.
#[must_use = "ended values are freed off the frame"]
pub fn end_session(world: &mut World) -> Vec<Box<dyn Send>> {
    let Some(hooks) = world.get_resource::<Hooks>() else {
        return Vec::new();
    };
    let restarts: Vec<Restart> = hooks.0.values().copied().collect();
    restarts
        .into_iter()
        .filter_map(|restart| restart(world))
        .collect()
}

/// The registered resources, for checking that no system ending a session writes one.
#[must_use]
pub fn registered_component_ids(world: &World) -> Vec<ComponentId> {
    world
        .get_resource::<Hooks>()
        .map(|hooks| hooks.0.keys().copied().collect())
        .unwrap_or_default()
}

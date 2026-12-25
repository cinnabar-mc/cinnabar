use super::*;
use std::sync::Arc;

/// Counts restarts and holds one session's data.
#[derive(Resource, Default)]
struct Probe {
    restarts: u32,
    data: Option<Arc<()>>,
}

impl SessionScoped for Probe {
    fn next_session(&mut self) -> Self {
        Self {
            restarts: self.restarts + 1,
            ..Self::default()
        }
    }
}

/// The ended value must leave the resource whole, so its owner frees it rather than the frame.
#[test]
fn ending_restarts_a_resource_and_hands_back_its_old_value() {
    let data = Arc::new(());
    let held = Arc::downgrade(&data);
    let mut app = App::new();
    app.insert_session_resource(Probe {
        restarts: 0,
        data: Some(data),
    });

    let ended = end_session(app.world_mut());
    let probe = app.world().resource::<Probe>();
    assert_eq!(probe.restarts, 1);
    assert!(probe.data.is_none());
    assert_eq!(ended.len(), 1);
    assert!(held.upgrade().is_some(), "the caller frees the ended value");
    drop(ended);
    assert!(held.upgrade().is_none());
}

/// Two hosts or plugins may both install a resource.
#[test]
fn registering_twice_restarts_once() {
    let mut app = App::new();
    app.insert_session_resource(Probe {
        restarts: 4,
        data: None,
    })
    .init_session_resource::<Probe>();
    let id = app.world().component_id::<Probe>().unwrap();
    assert_eq!(registered_component_ids(app.world()), [id]);

    assert_eq!(end_session(app.world_mut()).len(), 1);
    assert_eq!(app.world().resource::<Probe>().restarts, 5);
}

/// Mods remove resources while the client runs.
#[test]
fn an_absent_resource_is_skipped() {
    let mut world = World::new();
    assert!(end_session(&mut world).is_empty());
    world.init_session_resource::<Probe>();
    world.remove_resource::<Probe>();
    assert!(end_session(&mut world).is_empty());
    assert!(!world.contains_resource::<Probe>());
}

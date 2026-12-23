use bevy::prelude::*;
use render_scene::WorldFullbright;
use {
    crate::runtime::{shutdown::FatalError, world::ClientWorld},
    client_state::ClientFrameSet,
};

pub(super) fn configure(app: &mut App) {
    app.add_systems(
        Update,
        publish
            .after(ClientFrameSet::NetworkSend)
            .before(ClientFrameSet::UiPreparation),
    );
}

fn publish(
    runtime: Option<Res<super::ModRuntime>>,
    world: Option<Res<ClientWorld>>,
    fatal_error: Option<Res<FatalError>>,
    mut lighting: ResMut<WorldFullbright>,
) {
    let enabled = world
        .as_deref()
        .is_some_and(|world| world.session.is_some())
        && fatal_error.as_deref().is_none_or(|fatal| fatal.0.is_none())
        && runtime.as_deref().is_some_and(|runtime| {
            !runtime.suspended
                && (0..runtime.hosts.host_count())
                    .any(|index| runtime.hosts.host(index).fullbright())
        });
    if lighting.0 != enabled {
        lighting.0 = enabled;
    }
}

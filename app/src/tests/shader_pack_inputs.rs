use bevy::{ecs::schedule::ApplyDeferred, prelude::*};
use render_scene::shaderpack::{ShaderPackRequest, ShaderPackStatus};

use crate::shader_pack_inputs::ShaderPackInputsPlugin;

/// Shader inputs cost nothing while the render mode requests no pack.
#[test]
fn idle_inputs_execute_no_systems() {
    let mut app = App::new();
    app.init_resource::<ShaderPackRequest>()
        .init_resource::<ShaderPackStatus>()
        .add_plugins(ShaderPackInputsPlugin);
    let executed = app.world_mut().schedule_scope(Update, |world, schedule| {
        schedule.initialize(world).unwrap();
        let before = schedule
            .systems()
            .unwrap()
            .map(|(id, system)| (id, system.get_last_run()))
            .collect::<std::collections::HashMap<_, _>>();
        schedule.run(world);
        schedule
            .systems()
            .unwrap()
            .filter(|(id, system)| {
                system.system_type() != std::any::TypeId::of::<ApplyDeferred>()
                    && before[id] != system.get_last_run()
            })
            .count()
    });
    assert_eq!(executed, 0);
}

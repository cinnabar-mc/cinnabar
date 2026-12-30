//! Resources installed together share a main-world fetch and a deferred command queue.

use bevy::{
    ecs::component::Mutable,
    prelude::{Commands, DetectChanges, Res, ResMut},
    render::{RenderApp, extract_resource::ExtractResource},
};

/// Refreshes a retained target immediately. Only first publication or recovery needs a command.
pub(crate) fn refresh<R: ExtractResource<RenderApp, Source = R, Mutability = Mutable>>(
    commands: &mut Commands,
    source: Option<&Res<R>>,
    target: Option<ResMut<R>>,
) {
    let Some(source) = source else { return };
    match target {
        None => commands.insert_resource(R::extract_resource(source)),
        Some(mut target) if source.is_changed() => *target = R::extract_resource(source),
        Some(_) => {}
    }
}

/// Keeps Bevy's per-resource change ticks, missing-source handling and deferred insertion.
/// Only group inputs with the same installation lifetime and no ordering between them.
macro_rules! resources {
    ($($name:ident: $resource:ty),+ $(,)?) => {{
        use bevy::{
            prelude::{Commands, Res, ResMut},
            render::Extract,
        };
        // One Extract means one SystemState::get and one main-world change tick for the group.
        #[derive(bevy::ecs::system::SystemParam)]
        struct Sources<'w> {
            $($name: Option<Res<'w, $resource>>,)+
        }
        |mut commands: Commands, sources: Extract<Sources<'static>>, $($name: Option<ResMut<$resource>>),+| {
            $($crate::extraction::refresh(&mut commands, sources.$name.as_ref(), $name);)+
        }
    }};
}

pub(crate) use resources;

#[cfg(test)]
mod tests {
    use bevy::{
        prelude::*,
        render::{ExtractSchedule, MainWorld},
    };
    use render_scene::{EntityShadowScene, WorldFullbright};

    /// Counts actual conversions independently of the render target's change tick.
    #[derive(Resource, Default)]
    struct Publication(std::sync::atomic::AtomicUsize);

    impl bevy::render::extract_resource::ExtractResource<bevy::render::RenderApp> for Publication {
        type Source = Self;

        fn extract_resource(source: &Self) -> Self {
            let serial = source.0.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1;
            Self(serial.into())
        }
    }

    #[test]
    fn a_batch_skips_unchanged_conversions_and_updates_existing_targets_before_flush() {
        use std::sync::atomic::Ordering;
        let mut main = MainWorld::default();
        main.init_resource::<Publication>();
        main.insert_resource(WorldFullbright(false));
        let mut render = World::new();
        render.insert_resource(main);
        let mut schedule = Schedule::new(ExtractSchedule);
        schedule.set_apply_final_deferred(false);
        schedule.add_systems(resources!(publication: Publication, light: WorldFullbright));
        schedule.run(&mut render);
        schedule.apply_deferred(&mut render);
        let first = render.resource_ref::<Publication>().last_changed();
        render
            .resource_mut::<MainWorld>()
            .insert_resource(WorldFullbright(true));
        schedule.run(&mut render);
        assert!(render.resource::<WorldFullbright>().0);
        assert_eq!(render.resource_ref::<Publication>().last_changed(), first);
        assert_eq!(
            render
                .resource::<MainWorld>()
                .resource::<Publication>()
                .0
                .load(Ordering::Relaxed),
            1
        );
        schedule.apply_deferred(&mut render);
        render
            .resource_mut::<MainWorld>()
            .resource_mut::<Publication>()
            .set_changed();
        schedule.run(&mut render);
        assert_eq!(
            render.resource::<Publication>().0.load(Ordering::Relaxed),
            2
        );
        schedule.apply_deferred(&mut render);
        render
            .resource_mut::<MainWorld>()
            .remove_resource::<Publication>();
        schedule.run(&mut render);
        schedule.apply_deferred(&mut render);
        assert_eq!(
            render.resource::<Publication>().0.load(Ordering::Relaxed),
            2
        );
    }

    #[test]
    fn extraction_tracks_each_publication_and_restores_missing_targets() {
        let mut main = MainWorld::default();
        main.init_resource::<EntityShadowScene>();
        let mut render = World::new();
        render.insert_resource(main);
        let mut schedule = Schedule::new(ExtractSchedule);
        schedule.set_executor(bevy::ecs::schedule::SingleThreadedExecutor::new());
        schedule.set_apply_final_deferred(false);
        schedule.add_systems(resources!(shadows: EntityShadowScene, light: WorldFullbright));
        schedule.run(&mut render);
        assert!(!render.contains_resource::<EntityShadowScene>());
        schedule.apply_deferred(&mut render);
        assert!(render.resource::<EntityShadowScene>().0.shadows.is_empty());
        assert!(!render.contains_resource::<WorldFullbright>());

        {
            let mut main = render.resource_mut::<MainWorld>();
            main.insert_resource(WorldFullbright(true));
            main.resource_mut::<EntityShadowScene>()
                .0
                .publish(&[Default::default(); 30]);
        }
        schedule.run(&mut render);
        schedule.apply_deferred(&mut render);
        assert_eq!(render.resource::<EntityShadowScene>().0.shadows.len(), 30);
        let light_tick = render.resource_ref::<WorldFullbright>().last_changed();
        render
            .resource_mut::<MainWorld>()
            .resource_mut::<EntityShadowScene>()
            .0
            .publish(&[]);
        schedule.run(&mut render);
        schedule.apply_deferred(&mut render);
        assert!(render.resource::<EntityShadowScene>().0.shadows.is_empty());
        assert_eq!(
            render.resource_ref::<WorldFullbright>().last_changed(),
            light_tick
        );

        render.remove_resource::<WorldFullbright>();
        schedule.run(&mut render);
        assert!(!render.contains_resource::<WorldFullbright>());
        schedule.apply_deferred(&mut render);
        assert_eq!(*render.resource::<WorldFullbright>(), WorldFullbright(true));
    }
}

/// Frame systems need the same scheduling class as native UI and animation work.
pub(super) fn prepare_frame_thread() {
    // SAFETY: This changes only the calling frame worker's requested QoS.
    let status = unsafe {
        libc::pthread_set_qos_class_self_np(libc::qos_class_t::QOS_CLASS_USER_INTERACTIVE, 0)
    };
    if status != 0 {
        bevy::log::warn!(
            status,
            "could not set interactive scheduling for a frame thread"
        );
    }
}

#[cfg(test)]
mod tests {
    use crate::thread_budget::ThreadBudget;
    use bevy::{
        app::SubApp,
        ecs::schedule::{MainThreadExecutor, MultiThreadedExecutor},
        prelude::{App, IntoScheduleConfigs, World},
        render::{Render, RenderApp, RenderSystems},
    };

    /// Establishes a lower starting class on this isolated test thread only.
    fn start_at_default_qos() {
        // SAFETY: The API changes only the calling test thread.
        let status =
            unsafe { libc::pthread_set_qos_class_self_np(libc::qos_class_t::QOS_CLASS_DEFAULT, 0) };
        assert_eq!(status, 0);
    }

    /// Reads the requested native class without relying on scheduling or elapsed time.
    fn requested_qos() -> (u32, i32) {
        let mut class = libc::qos_class_t::QOS_CLASS_UNSPECIFIED;
        let mut relative = 0;
        // SAFETY: Both outputs are valid and pthread_self identifies this live thread.
        let status = unsafe {
            libc::pthread_get_qos_class_np(libc::pthread_self(), &mut class, &mut relative)
        };
        assert_eq!(status, 0);
        (class as u32, relative)
    }

    fn assert_qos(expected: libc::qos_class_t) {
        assert_eq!(requested_qos(), (expected as u32, 0));
    }

    #[test]
    fn compute_frame_worker_requests_interactive_qos() {
        let policy = ThreadBudget::task_pool_plugin().task_pool_options.compute;
        std::thread::spawn(move || {
            start_at_default_qos();
            if let Some(started) = policy.on_thread_spawn {
                started();
            }
            assert_qos(libc::qos_class_t::QOS_CLASS_USER_INTERACTIVE);
        })
        .join()
        .unwrap();
    }

    #[test]
    fn background_worker_policies_keep_the_default_class() {
        let policies = ThreadBudget::task_pool_plugin().task_pool_options;
        for policy in [policies.io, policies.async_compute] {
            std::thread::spawn(move || {
                start_at_default_qos();
                if let Some(started) = policy.on_thread_spawn {
                    started();
                }
                assert_qos(libc::qos_class_t::QOS_CLASS_DEFAULT);
            })
            .join()
            .unwrap();
        }
    }

    #[test]
    fn render_executor_requests_interactive_qos_on_its_own_thread() {
        let mut app = App::new();
        let mut render = SubApp::new();
        render
            .insert_resource(MainThreadExecutor::new())
            .add_schedule(Render::base_schedule())
            .edit_schedule(Render, |schedule| {
                schedule.set_executor(MultiThreadedExecutor::new());
            });
        app.insert_sub_app(RenderApp, render);
        let setup_qos = requested_qos();
        ThreadBudget::configure_frame_threads(&mut app);
        assert_eq!(requested_qos(), setup_qos);
        let mut render = app.remove_sub_app(RenderApp).unwrap();
        std::thread::spawn(move || {
            start_at_default_qos();
            render.add_systems(
                Render,
                (|_: &mut World| {
                    assert_qos(libc::qos_class_t::QOS_CLASS_USER_INTERACTIVE);
                })
                .in_set(RenderSystems::ExtractCommands)
                .run_if(bevy::ecs::schedule::common_conditions::run_once),
            );
            render.world_mut().run_schedule(Render);
            assert_qos(libc::qos_class_t::QOS_CLASS_USER_INTERACTIVE);
            start_at_default_qos();
            render.world_mut().run_schedule(Render);
            assert_qos(libc::qos_class_t::QOS_CLASS_DEFAULT);
        })
        .join()
        .unwrap();
    }
}

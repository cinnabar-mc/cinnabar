use bevy::{ecs::world::CommandQueue, prelude::World};
use {super::*, launcher::menu::auth::AuthState};

fn child_guard(exited: bool) -> CoreProcessGuard {
    #[cfg(windows)]
    let mut command = {
        let mut command = Command::new("cmd.exe");
        command.args(["/Q", "/C", if exited { "exit 0" } else { "set /p hold=" }]);
        command
    };
    #[cfg(unix)]
    let mut command = {
        let mut command = Command::new("sh");
        command.args(["-c", if exited { "exit 0" } else { "read -r hold" }]);
        command
    };
    let mut child = command
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    if exited {
        assert!(child.wait().unwrap().success());
    }
    let mut guard = CoreProcessGuard::default();
    guard.replace(child);
    guard
}

fn fixture(exited: bool) -> (LauncherCoreSlot, MenuRuntime, World, PathBuf) {
    let layout = launcher::test_support::scratch("launcher-child-recovery");
    let socket_dir = layout.account_socket_dir(std::process::id(), 0);
    let directory = SessionDirectoryGuard::bind(socket_dir.clone()).unwrap();
    std::fs::write(bridge::session_endpoint_path(&socket_dir), []).unwrap();
    #[cfg(unix)]
    std::fs::write(bridge::control_endpoint_path(&socket_dir), []).unwrap();
    let slot = LauncherCoreSlot {
        core: Some(LauncherCore {
            _guard: child_guard(exited),
            _directory: directory,
            socket_dir: socket_dir.clone(),
            authenticated: false,
            auth_cache: None,
            attached: true,
        }),
        failed: None,
        ..Default::default()
    };
    let mut menu = MenuRuntime::new_with_layout(
        true,
        Some(2),
        "Fixture".into(),
        layout,
        crate::player_skin::LocalPlayerSkin::generated_default("Fixture"),
    );
    menu.account.control_auth = Some(AuthState::SignedOut);
    let mut world = World::new();
    world.insert_resource(LauncherAccount(
        launcher_host::launcher_account::LauncherAccount::new(
            socket_dir.clone(),
            socket_dir.join("artwork"),
            None,
        ),
    ));
    (slot, menu, world, socket_dir)
}

/// Past the first restart delay after a quick exit.
const AFTER_FIRST_DELAY: Duration = Duration::from_secs(1);

fn drive(slot: &mut LauncherCoreSlot, menu: &mut MenuRuntime, world: &mut World, idle: bool) {
    drive_at(slot, menu, world, idle, Instant::now());
}

fn drive_at(
    slot: &mut LauncherCoreSlot,
    menu: &mut MenuRuntime,
    world: &mut World,
    idle: bool,
    now: Instant,
) {
    let mut queue = CommandQueue::default();
    slot.drive(
        &mut Commands::new(&mut queue, world),
        menu,
        idle,
        false,
        None,
        now,
    );
    queue.apply(world);
}

#[test]
fn dead_child_detaches_clients_during_play_and_retries_unchanged_auth_when_idle() {
    let (mut slot, mut menu, mut world, socket_dir) = fixture(true);
    // A failed-mode latch must not suppress recovery of a child that subsequently existed.
    slot.failed = Some(false);
    let exited_at = Instant::now();
    drive_at(&mut slot, &mut menu, &mut world, false, exited_at);
    assert!(
        slot.core.is_none(),
        "a dead child cannot serve another join"
    );
    assert!(slot.failed.is_none());
    assert!(!world.contains_resource::<LauncherAccount>());
    assert!(menu.account.control_auth.is_none());
    assert!(
        !socket_dir.exists(),
        "the dead core's stale endpoint is reclaimed"
    );
    assert!(!menu.layout.core_executable.exists());

    drive_at(&mut slot, &mut menu, &mut world, true, exited_at);
    assert!(
        slot.failed.is_none(),
        "a core that just exited is not restarted before its backoff delay"
    );
    drive_at(
        &mut slot,
        &mut menu,
        &mut world,
        true,
        exited_at + AFTER_FIRST_DELAY,
    );
    assert_eq!(
        slot.failed,
        Some(false),
        "idle must attempt the same auth mode again"
    );
}

#[test]
fn healthy_child_and_account_client_survive_idle_and_active_frames() {
    let (mut slot, mut menu, mut world, socket_dir) = fixture(false);
    let pid = slot.core.as_ref().unwrap()._guard.id();
    for idle in [false, true, false, true] {
        drive(&mut slot, &mut menu, &mut world, idle);
        assert_eq!(slot.core.as_ref().unwrap()._guard.id(), pid);
        assert!(world.contains_resource::<LauncherAccount>());
        assert_eq!(menu.account.control_auth, Some(AuthState::SignedOut));
        assert!(socket_dir.exists());
        assert!(slot.failed.is_none());
    }
}

/// Installs a core executable that exits as soon as it starts and offers no IPC.
fn install_exiting_core(menu: &MenuRuntime) {
    let executable = &menu.layout.core_executable;
    std::fs::create_dir_all(executable.parent().unwrap()).unwrap();
    #[cfg(windows)]
    std::fs::copy(
        PathBuf::from(std::env::var_os("SystemRoot").unwrap()).join("System32/where.exe"),
        executable,
    )
    .unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::write(executable, "#!/bin/sh\nexit 0\n").unwrap();
        std::fs::set_permissions(executable, std::fs::Permissions::from_mode(0o700)).unwrap();
    }
}

#[test]
fn dead_child_is_replaced_without_a_sign_in_change_and_waits_for_new_readiness() {
    let (mut slot, mut menu, mut world, socket_dir) = fixture(true);
    let old_pid = slot.core.as_ref().unwrap()._guard.id();
    // A harmless process fixture proves production spawn/adoption.
    install_exiting_core(&menu);
    let exited_at = Instant::now();
    drive_at(&mut slot, &mut menu, &mut world, true, exited_at);
    assert!(slot.core.is_none(), "the restart waits for its backoff");
    drive_at(
        &mut slot,
        &mut menu,
        &mut world,
        true,
        exited_at + AFTER_FIRST_DELAY,
    );
    let core = slot
        .core
        .as_ref()
        .expect("same-mode dead child must restart");
    assert_ne!(core._guard.id(), old_pid);
    assert!(!core.authenticated);
    assert!(
        !core.attached,
        "old readiness must not attach clients to the replacement"
    );
    assert!(slot.failed.is_none());
    assert!(!world.contains_resource::<LauncherAccount>());
    assert!(!bridge::session_endpoint_path(&socket_dir).exists());
    #[cfg(unix)]
    assert!(!bridge::control_endpoint_path(&socket_dir).exists());
}

#[test]
fn a_core_that_keeps_exiting_quickly_is_given_up_on_until_a_refresh() {
    let (mut slot, mut menu, mut world, _) = fixture(true);
    install_exiting_core(&menu);
    // Past the longest delay, but each run stays far below the stable run that resets it.
    let step = Duration::from_secs(9);
    let mut now = Instant::now();
    let mut restarts = 0;
    loop {
        drive_at(&mut slot, &mut menu, &mut world, true, now);
        assert!(slot.core.is_none(), "an exited core is retired");
        if slot.failed == Some(false) {
            break;
        }
        now += step;
        drive_at(&mut slot, &mut menu, &mut world, true, now);
        let core = slot.core.as_mut().expect("restarted after its delay");
        restarts += 1;
        test_time::eventually("the restarted core to exit", || {
            core._guard.exit_status().is_some()
        });
    }
    assert_eq!(
        restarts, 5,
        "five quick restarts, then the backoff gives up"
    );
    drive_at(&mut slot, &mut menu, &mut world, true, now + step * 10);
    assert!(slot.core.is_none(), "no restart after giving up");
    menu.catalog.feeds.profile_refresh_requested = true;
    drive_at(&mut slot, &mut menu, &mut world, true, now + step * 10);
    assert!(slot.core.is_some(), "a refresh retries the core");
}

#[test]
fn a_new_account_retires_the_authenticated_core_even_when_sign_in_mode_is_unchanged() {
    let (mut slot, mut menu, mut world, _) = fixture(false);
    let core = slot.core.as_mut().unwrap();
    core.authenticated = true;
    core.auth_cache = Some(menu.layout.auth_cache());
    menu.catalog.feeds.account_adding = true;
    menu.account.accounts.pending_ready = true;
    drive(&mut slot, &mut menu, &mut world, false);
    assert!(
        slot.core.is_some(),
        "active play keeps its owning account core"
    );
    drive(&mut slot, &mut menu, &mut world, true);
    assert!(slot.core.is_none());
    assert!(!world.contains_resource::<LauncherAccount>());
    assert!(
        menu.account.accounts.skip_control,
        "old profile data must not enter the new account"
    );
    // The retire signal belongs to `drive`; taking it here races the sender's drop.
    test_time::eventually_within(Duration::from_secs(5), "the retired core to stop", || {
        if slot.retiring.is_none() {
            return true;
        }
        drive(&mut slot, &mut menu, &mut world, true);
        false
    });
    assert_eq!(slot.failed, Some(true));
}

#[test]
fn account_switch_waits_for_the_previous_profiles_credential_save() {
    let (mut slot, mut menu, mut world, _) = fixture(false);
    let old_pid = slot.core.as_ref().unwrap()._guard.id();
    let (saved, pending) = crossbeam_channel::bounded(1);
    menu.account.accounts.remember = Some(pending);
    menu.account.accounts.operation = Some(launcher_host::accounts::Operation::Switch("2".into()));
    drive(&mut slot, &mut menu, &mut world, true);
    assert_eq!(slot.core.as_ref().unwrap()._guard.id(), old_pid);
    assert!(menu.account.accounts.operation.is_some());
    assert!(menu.account.accounts.work.is_none());
    drop(saved);
    menu.poll_accounts();
    assert!(
        menu.account.accounts.remember.is_none(),
        "an interrupted saver cannot stall account changes"
    );
    drive(&mut slot, &mut menu, &mut world, true);
    assert!(slot.core.is_none());
    assert!(menu.account.accounts.work.is_some());
}

#[test]
fn realm_membership_core_exit_retires_the_pending_dialog() {
    use launcher::menu::realm_membership::{Stage, State};
    for stage in [Stage::Verifying, Stage::Joining] {
        let (mut slot, mut menu, mut world, _) = fixture(true);
        menu.account.control_auth = Some(AuthState::Authenticated);
        menu.catalog.realm_membership.state = Some(State {
            stage,
            ..Default::default()
        });
        drive(&mut slot, &mut menu, &mut world, false);
        assert!(!world.contains_resource::<LauncherAccount>());
        assert!(
            menu.catalog.realm_membership.state.is_none(),
            "a detached account control cannot complete the dialog"
        );
    }
}

#[test]
fn an_exit_is_noticed_at_the_next_poll() {
    let (mut slot, mut menu, mut world, _) = fixture(true);
    let start = Instant::now();
    // The last poll found the core running; it exited since.
    slot.next_exit_poll = Some(start + EXIT_POLL_INTERVAL);
    drive_at(&mut slot, &mut menu, &mut world, false, start);
    assert!(
        slot.core.is_some(),
        "no exit check before the interval ends"
    );
    drive_at(
        &mut slot,
        &mut menu,
        &mut world,
        false,
        start + EXIT_POLL_INTERVAL,
    );
    assert!(slot.core.is_none(), "the exit is noticed at the next poll");
    assert!(
        world.get_resource::<LauncherAccount>().is_none(),
        "and the clients are detached"
    );
}

#[test]
fn a_join_between_exit_checks_is_not_routed_to_an_exited_core() {
    let (mut slot, mut menu, mut world, _) = fixture(true);
    let start = Instant::now();
    // The last check found the core running; it exited before the next one is due.
    slot.next_exit_poll = Some(start + EXIT_POLL_INTERVAL);
    drive_at(&mut slot, &mut menu, &mut world, false, start);
    assert!(
        slot.core.is_some(),
        "the paced check has not noticed the exit"
    );
    assert!(
        slot.begin_join("example.net:19132", false, false, true)
            .is_none(),
        "the join falls back to its own core at once"
    );
}

/// The parameters [`MenuRuntime::drive_account_services`] borrows from the world.
type AccountServiceParams = (
    Commands<'static, 'static>,
    Option<bevy::prelude::ResMut<'static, LauncherCoreSlot>>,
    Option<bevy::prelude::ResMut<'static, LauncherAccount>>,
);

/// Runs one frame of [`MenuRuntime::drive_account_services`] with `slot` as the account core.
fn drive_account_services(slot: LauncherCoreSlot, menu: &mut MenuRuntime, world: &mut World) {
    use bevy::ecs::system::SystemState;
    world.insert_resource(slot);
    let player = client_state::PlayerRuntime(player_state::PlayerState::new(1));
    let mut state: SystemState<AccountServiceParams> = SystemState::new(world);
    let (mut commands, slot, account) = state.get_mut(world).unwrap();
    menu.drive_account_services(&mut commands, false, &player, false, slot, account, None);
    state.apply(world);
}

#[test]
fn a_decision_on_the_account_core_sees_an_exit_since_the_last_check() {
    use launcher::menu::realm_membership::{Stage, State};
    for decision in [
        "held join",
        "profile refresh",
        "realm verify",
        "realm accept",
    ] {
        let (mut slot, mut menu, mut world, _) = fixture(true);
        // The last paced check found the core running; it exited since, and the next check is
        // not due for a long time.
        slot.next_exit_poll = Some(Instant::now() + Duration::from_secs(3600));
        match decision {
            "held join" => {
                menu.play.intents.join_sign_in_deadline =
                    Some(Instant::now() + Duration::from_secs(3600));
            }
            "profile refresh" => menu.catalog.feeds.profile_refresh_requested = true,
            realm => {
                menu.account.control_auth = Some(AuthState::Authenticated);
                menu.catalog.realm_membership.state = Some(State {
                    stage: if realm == "realm verify" {
                        Stage::Verifying
                    } else {
                        Stage::Joining
                    },
                    ..Default::default()
                });
            }
        }
        drive_account_services(slot, &mut menu, &mut world);
        assert!(
            world.resource::<LauncherCoreSlot>().core.is_none(),
            "{decision}: the exited core is retired in the same frame"
        );
        assert!(
            menu.catalog.realm_membership.state.is_none(),
            "{decision}: no reply from the exited core advances the Realm dialog"
        );
    }
}

#[test]
fn without_a_pending_decision_the_exit_waits_for_the_paced_check() {
    let (mut slot, mut menu, mut world, _) = fixture(true);
    slot.next_exit_poll = Some(Instant::now() + Duration::from_secs(3600));
    assert!(!menu.core_decision_pending());
    drive_account_services(slot, &mut menu, &mut world);
    assert!(world.resource::<LauncherCoreSlot>().core.is_some());
}

/// A run counts as stable only when a check saw the core running at the stable interval, so a
/// core that exits just short of it and is noticed just after it still uses up its retries.
#[test]
fn an_exit_just_short_of_a_stable_run_noticed_after_it_stays_quick() {
    use launcher_host::lifecycle::core_health::STABLE_RUN;
    let (mut slot, mut menu, mut world, _) = fixture(false);
    let started = Instant::now();
    slot.started = Some(started);
    for _ in 0..5 {
        slot.backoff.next_delay(Duration::ZERO);
    }
    let last_running = started + STABLE_RUN - Duration::from_millis(5);
    drive_at(&mut slot, &mut menu, &mut world, false, last_running);
    assert!(slot.core.is_some(), "the core is still running");
    // The core exits between that check and the next one, which lands past the stable run.
    slot.core.as_mut().unwrap()._guard = child_guard(true);
    drive_at(
        &mut slot,
        &mut menu,
        &mut world,
        false,
        last_running + EXIT_POLL_INTERVAL,
    );
    assert!(slot.core.is_none(), "the exit is noticed");
    assert_eq!(
        slot.failed,
        Some(false),
        "a run never seen alive for the stable interval leaves the retries exhausted"
    );
}

#[test]
fn a_rejected_sign_in_retires_the_idle_core_and_checks_the_saved_account_again() {
    use launcher_host::auth::test_support::{event_child_holding, supervisor};
    let (mut slot, mut menu, mut world, _) = fixture(false);
    let cache = menu.layout.auth_cache();
    let core = slot.core.as_mut().unwrap();
    core.authenticated = true;
    core.auth_cache = Some(cache);
    let (child, directory) = event_child_holding(&[]);
    menu.account.auth_process = Some(supervisor(child, AuthState::Authenticated, true));
    menu.account.auth_attempted = true;
    menu.account.control_auth = Some(AuthState::Failed("Sign in again.".into()));

    drive(&mut slot, &mut menu, &mut world, false);
    assert!(slot.core.is_some(), "a core in use is never retired");
    assert!(menu.account.auth_attempted);

    drive(&mut slot, &mut menu, &mut world, true);
    assert!(slot.core.is_none(), "the core cannot adopt another sign-in");
    assert!(!world.contains_resource::<LauncherAccount>());
    assert!(menu.account.control_auth.is_none());
    assert!(
        menu.account.auth_process.is_none() && !menu.account.auth_attempted,
        "the menu must check the saved account again"
    );
    assert!(
        slot.retiring.is_some(),
        "the frame must not wait for the core to stop"
    );
    test_time::eventually_within(Duration::from_secs(5), "the rejected core to stop", || {
        if slot.retiring.is_none() {
            return true;
        }
        assert!(slot.failed.is_none(), "a replacement waits for the core");
        drive(&mut slot, &mut menu, &mut world, true);
        false
    });
    assert_eq!(slot.failed, Some(false), "then the replacement is tried");
    std::fs::remove_dir_all(directory).unwrap();
}

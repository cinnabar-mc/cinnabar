//! Shows the render host's shader-pack load state: a pressless standing toast while a slow
//! load runs, an ordinary toast with the outcome, and the failure in the Shaders tab
//! while the failed pack is selected.

use std::{ops::DerefMut, time::Duration};

use launcher::menu::shader_pack_status::{
    PackIssue, PackLoad, PackNotices, PackToast, failure_description, warning_description,
};
use ui::{RenderMode, StandingToast};

use super::MenuRuntime;
use crate::ui_resources::UiRuntimeResource;

/// The standing toast's cause; Discord join toasts, the other standing toasts, use user ids.
const LOADING_TOAST: u64 = 0;

#[derive(Debug, Default)]
pub(super) struct ShaderPackStatusUi {
    notices: PackNotices,
    failure: Option<Failure>,
    loading: Option<String>, // the pack the render host is loading
}

/// The pack that failed, by name, with the Renderer row's description of why.
#[derive(Debug)]
struct Failure {
    pack: String,
    reason: String,
    description: PackIssue,
}

impl MenuRuntime {
    /// Whether load feedback still needs a final outcome or cancellation update.
    pub(super) fn has_shader_pack_feedback(&self) -> bool {
        self.renderer.shader_pack_status.loading.is_some()
    }

    /// Mirrors the render host's `load` state at `now`: raises the toast each change calls
    /// for and keeps the failure for the Renderer row. Touches `runtime` only on a change.
    pub fn sync_shader_pack_status(
        &mut self,
        load: PackLoad<'_>,
        runtime: &mut impl DerefMut<Target = UiRuntimeResource>,
        now: Duration,
    ) {
        let status = &mut self.renderer.shader_pack_status;
        match load {
            PackLoad::Failed { pack, reason }
            | PackLoad::Ready {
                pack,
                warnings: Some(reason),
            } => {
                if !status.failure.as_ref().is_some_and(|failure| {
                    failure.pack == pack
                        && failure.reason == reason
                        && matches!(failure.description, PackIssue::Warning(_))
                            == matches!(load, PackLoad::Ready { .. })
                }) {
                    status.failure = Some(Failure {
                        pack: pack.to_owned(),
                        reason: reason.to_owned(),
                        description: if matches!(load, PackLoad::Ready { .. }) {
                            PackIssue::Warning(warning_description(reason).into())
                        } else {
                            PackIssue::Failure(failure_description(reason).into())
                        },
                    });
                }
            }
            _ => status.failure = None,
        }
        match load {
            PackLoad::Loading { pack, .. } => {
                if status.loading.as_deref() != Some(pack) {
                    status.loading = Some(pack.to_owned());
                }
            }
            _ => status.loading = None,
        }
        let millis = u64::try_from(now.as_millis()).unwrap_or(u64::MAX);
        let standing = runtime.hud().standing_toast();
        let ours = standing.is_some_and(|toast| toast.id == LOADING_TOAST && toast.press.is_none());
        if !ours {
            status.notices.loading_toast_missing();
        }
        let can_stand = !standing.is_some_and(|toast| {
            toast.press.is_some()
                && millis
                    < toast
                        .until_millis
                        .saturating_add(ui::TOAST_SLIDE_OUT_MILLIS)
        });
        let Some(toast) = status.notices.observe(load, now, can_stand) else {
            return;
        };
        match toast {
            PackToast::Loading { title, message } => {
                runtime.stand_toast(StandingToast {
                    id: LOADING_TOAST,
                    title: title.into(),
                    message: message.into(),
                    press: None,
                    since_millis: millis,
                    until_millis: u64::MAX,
                });
            }
            PackToast::Outcome { title, message } => {
                if ours {
                    runtime.retire_standing_toast(millis);
                }
                runtime.push_client_toast(title.into(), message.into(), millis);
            }
            PackToast::Withdraw => {
                if ours {
                    runtime.retire_standing_toast(millis);
                }
            }
        }
    }

    /// Load feedback for the selected shader pack while it is the chosen renderer.
    pub(super) fn renderer_issue(&self) -> Option<PackIssue> {
        let failure = self.renderer.shader_pack_status.failure.as_ref()?;
        (self.renderer.render_mode == RenderMode::ShaderPack
            && self.renderer.shader_pack.as_deref() == Some(failure.pack.as_str()))
        .then(|| failure.description.clone())
    }

    /// Whether the render host is still loading the selected shader pack.
    pub(super) fn renderer_loading(&self) -> bool {
        self.renderer.render_mode == RenderMode::ShaderPack
            && self.renderer.shader_pack_status.loading.is_some()
            && self.renderer.shader_pack_status.loading == self.renderer.shader_pack
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use client_ui::ui_runtime::UiRuntime;
    use launcher::menu::shader_pack_status::LOADING_TOAST_DELAY;
    use std::sync::Arc;
    use ui::ToastPress;

    const REASON: &str = "composite: composite.fsh:2: parse: Unknown variable: undefined_name";

    fn shader_pack_menu(selected: &str) -> MenuRuntime {
        let mut menu = MenuRuntime::new(true, 2, "Steve".to_owned());
        menu.sync_shader_packs(vec!["Dusk.zip".to_owned(), "Lumen".to_owned()]);
        menu.renderer.render_mode = RenderMode::ShaderPack;
        menu.renderer.shader_pack = Some(selected.to_owned());
        menu
    }

    fn millis(at: Duration) -> u64 {
        u64::try_from(at.as_millis()).unwrap()
    }

    fn shown(runtime: &UiRuntime, at: Duration) -> Option<(String, String)> {
        runtime
            .hud()
            .showing_toast(millis(at))
            .map(|toast| (toast.title.to_owned(), toast.message.to_owned()))
    }

    #[test]
    fn usable_packs_keep_warning_severity_in_the_menu() {
        let mut menu = shader_pack_menu("Dusk.zip");
        let mut runtime = UiRuntimeResource(UiRuntime::new(1));
        menu.sync_shader_pack_status(
            PackLoad::Ready {
                pack: "Dusk.zip",
                warnings: Some("shadow: unsupported output"),
            },
            &mut &mut runtime,
            Duration::ZERO,
        );
        assert!(
            matches!(menu.view().renderer_issue, Some(PackIssue::Warning(message)) if message.contains("shadow"))
        );
        assert!(!menu.view().shader_pack_loading);
    }

    #[test]
    fn shader_dimension_diagnostics_update_without_repeated_outcome_toasts() {
        let mut menu = shader_pack_menu("Dusk.zip");
        let mut runtime = UiRuntimeResource(UiRuntime::new(1));
        let ready = |warnings| PackLoad::Ready {
            pack: "Dusk.zip",
            warnings,
        };
        let failed = |reason| PackLoad::Failed {
            pack: "Dusk.zip",
            reason,
        };

        menu.sync_shader_pack_status(ready(None), &mut &mut runtime, Duration::ZERO);
        let before = runtime.hud().toasts().len();
        menu.sync_shader_pack_status(
            ready(Some("shadow: unavailable in the End")),
            &mut &mut runtime,
            Duration::ZERO,
        );
        assert_eq!(runtime.hud().toasts().len(), before);
        assert!(matches!(
            menu.view().renderer_issue,
            Some(PackIssue::Warning(message)) if message.contains("unavailable in the End")
        ));

        menu.sync_shader_pack_status(failed(REASON), &mut &mut runtime, Duration::ZERO);
        assert_eq!(runtime.hud().toasts().len(), before + 1);
        assert!(matches!(
            menu.view().renderer_issue,
            Some(PackIssue::Failure(_))
        ));

        menu.sync_shader_pack_status(ready(None), &mut &mut runtime, Duration::ZERO);
        assert_eq!(runtime.hud().toasts().len(), before + 1);
        assert_eq!(menu.view().renderer_issue, None);
        let distinct_reason = "a different dimension failed";
        for (reason, additional_toasts) in [
            (REASON, 1),
            (distinct_reason, 2),
            (distinct_reason, 2),
            (REASON, 2),
            (distinct_reason, 2),
        ] {
            menu.sync_shader_pack_status(failed(reason), &mut &mut runtime, Duration::ZERO);
            assert_eq!(runtime.hud().toasts().len(), before + additional_toasts);
            assert!(matches!(
                menu.view().renderer_issue,
                Some(PackIssue::Failure(message)) if message.contains(reason)
            ));
        }
    }

    #[test]
    fn a_slow_load_stands_then_gives_way_to_its_outcome() {
        let mut menu = shader_pack_menu("Dusk.zip");
        let mut runtime = UiRuntimeResource(UiRuntime::new(1));
        let loading = |programs| PackLoad::Loading {
            pack: "Dusk.zip",
            programs,
            pipelines: None,
        };
        menu.sync_shader_pack_status(loading(None), &mut &mut runtime, Duration::ZERO);
        assert!(runtime.hud().standing_toast().is_none());
        let stood = LOADING_TOAST_DELAY;
        menu.sync_shader_pack_status(loading(Some((4, 10))), &mut &mut runtime, stood);
        let held = stood + Duration::from_secs(20);
        assert_eq!(
            shown(&runtime, held),
            Some((
                "Loading shader pack Dusk…".to_owned(),
                "Translated 4 of 10 programs".to_owned()
            )),
            "it stands for as long as the load runs"
        );
        let ready = held + Duration::from_secs(1);
        menu.sync_shader_pack_status(
            PackLoad::Ready {
                pack: "Dusk.zip",
                warnings: None,
            },
            &mut &mut runtime,
            ready,
        );
        let after = ready + Duration::from_millis(ui::TOAST_SLIDE_OUT_MILLIS);
        assert_eq!(
            shown(&runtime, after),
            Some(("Shader pack Dusk loaded".to_owned(), String::new()))
        );
        let retired = runtime
            .hud()
            .standing_toast()
            .map(|toast| toast.until_millis);
        assert_eq!(retired, Some(millis(ready)), "the loading toast slid out");
    }

    #[test]
    fn the_join_toast_sync_leaves_the_loading_toast_standing() {
        let mut menu = shader_pack_menu("Dusk.zip");
        menu.show_world();
        let mut runtime = UiRuntimeResource(UiRuntime::new(1));
        let loading = PackLoad::Loading {
            pack: "Dusk.zip",
            programs: None,
            pipelines: None,
        };
        menu.sync_shader_pack_status(loading, &mut &mut runtime, Duration::ZERO);
        menu.sync_shader_pack_status(loading, &mut &mut runtime, LOADING_TOAST_DELAY);
        menu.sync_join_toast(&mut &mut runtime, LOADING_TOAST_DELAY * 2);
        let standing = runtime.hud().standing_toast().unwrap();
        assert_eq!(standing.until_millis, u64::MAX, "no join request to retire");
    }

    #[test]
    fn a_failure_toasts_once_and_explains_itself_while_selected() {
        let mut menu = shader_pack_menu("Dusk.zip");
        let mut runtime = UiRuntimeResource(UiRuntime::new(1));
        let failed = PackLoad::Failed {
            pack: "Dusk.zip",
            reason: REASON,
        };
        for frame in 0..3 {
            menu.sync_shader_pack_status(failed, &mut &mut runtime, Duration::from_millis(frame));
        }
        assert_eq!(
            runtime.hud().toasts().len(),
            1,
            "one toast for the transition"
        );
        assert_eq!(
            shown(&runtime, Duration::ZERO).map(|toast| toast.1),
            Some(REASON.to_owned())
        );
        let description = menu.view().renderer_issue.expect("selected pack failed");
        assert!(
            description.description().contains(REASON),
            "{description:?}"
        );
        menu.renderer.shader_pack = Some("Lumen".to_owned());
        assert_eq!(menu.view().renderer_issue, None, "another pack is selected");
        menu.renderer.shader_pack = Some("Dusk.zip".to_owned());
        menu.renderer.render_mode = RenderMode::Vanilla;
        assert_eq!(menu.view().renderer_issue, None, "Vanilla is selected");
        menu.renderer.render_mode = RenderMode::ShaderPack;
        let retry = PackLoad::Loading {
            pack: "Dusk.zip",
            programs: None,
            pipelines: None,
        };
        menu.sync_shader_pack_status(retry, &mut &mut runtime, Duration::from_secs(9));
        assert_eq!(menu.view().renderer_issue, None, "loading it again");
        assert!(menu.view().shader_pack_loading, "the retry is loading");
        menu.renderer.shader_pack = Some("Lumen".to_owned());
        assert!(!menu.view().shader_pack_loading, "another pack is selected");
    }

    #[test]
    fn unchanged_loading_returns_after_the_ui_session_resets() {
        let mut menu = shader_pack_menu("Dusk.zip");
        let mut runtime = UiRuntimeResource(UiRuntime::new(1));
        let loading = PackLoad::Loading {
            pack: "Dusk.zip",
            programs: Some((4, 4)),
            pipelines: None,
        };
        menu.sync_shader_pack_status(loading, &mut &mut runtime, Duration::ZERO);
        menu.sync_shader_pack_status(loading, &mut &mut runtime, LOADING_TOAST_DELAY);
        assert!(runtime.hud().standing_toast().is_some());
        runtime.begin_session(2);
        assert!(runtime.hud().standing_toast().is_none());
        let now = LOADING_TOAST_DELAY + Duration::from_secs(1);
        menu.sync_shader_pack_status(loading, &mut &mut runtime, now);
        let standing = runtime.hud().standing_toast().expect("loading feedback");
        assert_eq!(standing.id, LOADING_TOAST);
        assert_eq!(standing.message.as_ref(), "Building pipelines");
        assert_eq!(standing.until_millis, u64::MAX);
        menu.sync_shader_pack_status(loading, &mut &mut runtime, now + Duration::from_secs(1));
        assert_eq!(
            runtime.hud().standing_toast().unwrap().since_millis,
            millis(now)
        );
    }

    #[test]
    fn unchanged_loading_returns_after_a_join_toast_expires() {
        let mut menu = shader_pack_menu("Dusk.zip");
        let mut runtime = UiRuntimeResource(UiRuntime::new(1));
        let loading = PackLoad::Loading {
            pack: "Dusk.zip",
            programs: Some((4, 4)),
            pipelines: None,
        };
        menu.sync_shader_pack_status(loading, &mut &mut runtime, Duration::ZERO);
        menu.sync_shader_pack_status(loading, &mut &mut runtime, LOADING_TOAST_DELAY);
        runtime.stand_toast(StandingToast {
            id: 7,
            title: Arc::from("Join request"),
            message: Arc::from(""),
            press: Some(ToastPress::JoinRequests),
            since_millis: 0,
            until_millis: 30_000,
        });
        menu.sync_shader_pack_status(loading, &mut &mut runtime, Duration::from_secs(1));
        assert_eq!(runtime.hud().standing_toast().unwrap().id, 7);
        menu.sync_shader_pack_status(loading, &mut &mut runtime, Duration::from_secs(31));
        let standing = runtime.hud().standing_toast().unwrap();
        assert_eq!(standing.id, LOADING_TOAST);
        assert_eq!(standing.message.as_ref(), "Building pipelines");
    }

    #[test]
    fn a_blocked_loading_notice_retries_when_the_slot_is_retired() {
        let mut menu = shader_pack_menu("Dusk.zip");
        let mut runtime = UiRuntimeResource(UiRuntime::new(1));
        runtime.stand_toast(StandingToast {
            id: 7,
            title: Arc::from("Join request"),
            message: Arc::from(""),
            press: Some(ToastPress::JoinRequests),
            since_millis: 0,
            until_millis: 30_000,
        });
        let loading = PackLoad::Loading {
            pack: "Dusk.zip",
            programs: None,
            pipelines: None,
        };
        menu.sync_shader_pack_status(loading, &mut &mut runtime, Duration::ZERO);
        menu.sync_shader_pack_status(loading, &mut &mut runtime, LOADING_TOAST_DELAY);
        runtime.retire_standing_toast(1000);
        menu.sync_shader_pack_status(loading, &mut &mut runtime, Duration::from_secs(2));
        assert_eq!(runtime.hud().standing_toast().unwrap().id, LOADING_TOAST);
    }

    #[test]
    fn a_join_request_toast_keeps_its_slot() {
        let mut menu = shader_pack_menu("Dusk.zip");
        let mut runtime = UiRuntimeResource(UiRuntime::new(1));
        runtime.stand_toast(StandingToast {
            id: 7,
            title: Arc::from("Alex wants to join"),
            message: Arc::from(""),
            press: Some(ToastPress::JoinRequests),
            since_millis: 0,
            until_millis: 30_000,
        });
        let loading = PackLoad::Loading {
            pack: "Dusk.zip",
            programs: None,
            pipelines: None,
        };
        menu.sync_shader_pack_status(loading, &mut &mut runtime, Duration::ZERO);
        menu.sync_shader_pack_status(loading, &mut &mut runtime, LOADING_TOAST_DELAY);
        menu.sync_shader_pack_status(PackLoad::Idle, &mut &mut runtime, LOADING_TOAST_DELAY * 2);
        let standing = runtime.hud().standing_toast().unwrap();
        assert_eq!(standing.id, 7);
        assert_eq!(standing.until_millis, 30_000, "not retired by the pack");
    }
}

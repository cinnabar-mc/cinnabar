use {
    super::*,
    crate::paint::Canvas,
    crate::review_tests::paint,
    launcher::menu::MenuView,
    launcher::mods::{ActiveMod, Library, Permission},
    std::{collections::HashMap, sync::Arc},
    ui::IconRef,
};

#[test]
fn marketplace_browsing_is_hidden_for_empty_and_populated_libraries() {
    use launcher::menu::auth::AuthState;
    for auth in [AuthState::SignedOut, AuthState::Authenticated] {
        for populated in [false, true] {
            for busy in [false, true] {
                let mut view = MenuView::new(true, "Player".into());
                view.auth_state = auth.clone();
                let snapshot = Arc::make_mut(&mut view.mods);
                snapshot.library.busy = busy;
                if populated {
                    snapshot.library.installed.push(installed(1, "zoom"));
                    snapshot.library.active.push(ActiveMod {
                        id: 1,
                        status: Status::Running,
                    });
                }
                let (hits, labels, _) = render_view(view, &HashMap::new(), 800.0);
                assert!(!labels.concat().to_ascii_lowercase().contains("marketplace"));
                assert!(hits.iter().all(|action| !matches!(action,
                    MenuAction::Mods(action) if !matches!(action,
                        Action::Import | Action::ReloadAll | Action::ToggleActive
                        | Action::ToggleAvailable | Action::ReadMore(_)
                    )
                )));
                assert_eq!(hits.contains(&command(Action::Import)), !busy);
                assert_eq!(
                    hits.contains(&command(Action::ReloadAll)),
                    populated && !busy
                );
            }
        }
    }
}

#[test]
fn empty_library_offers_sign_in_and_local_imports() {
    let (hits, labels) = render(Snapshot::default());
    assert!(
        labels
            .iter()
            .any(|label| label == "Import a .wasm file to add a mod.")
    );
    assert!(hits.contains(&MenuAction::StartSignIn));
    assert!(hits.contains(&command(Action::Import)));
    assert!(
        labels
            .iter()
            .any(|label| label.contains("same Xbox account"))
    );
}

#[test]
fn marketplace_guidance_uses_the_current_authentication_step() {
    use launcher::menu::auth::AuthState;
    for (auth, title, action) in [
        (AuthState::Checking, "Checking your account…", None),
        (
            AuthState::AwaitingCode {
                uri: "https://example.invalid/sign-in".into(),
                code: "PRIVATE-CODE".into(),
            },
            "Finish signing in with your browser.",
            Some(MenuAction::OpenSignInLink),
        ),
        (
            AuthState::AwaitingXboxSignup {
                uri: "https://example.invalid/profile".into(),
            },
            "Finish signing in with your browser.",
            Some(MenuAction::OpenSignInLink),
        ),
        (
            AuthState::Failed("PRIVATE-ERROR".into()),
            "Sign in again to sync mods.",
            Some(MenuAction::StartSignIn),
        ),
        (
            AuthState::Authenticated,
            "Choose Add to Cinnabar on the website. Downloads appear in My mods.",
            None,
        ),
    ] {
        let mut view = MenuView::new(true, "Player".into());
        view.auth_state = auth;
        let (hits, labels, _) = render_view(view, &HashMap::new(), 800.0);
        assert!(labels.iter().any(|label| label == title), "{title}");
        for candidate in [MenuAction::StartSignIn, MenuAction::OpenSignInLink] {
            assert_eq!(
                hits.contains(&candidate),
                action == Some(candidate),
                "{title}"
            );
        }
        assert!(labels.iter().all(|label| !label.contains("PRIVATE-")));
    }
}

#[test]
fn busy_library_preserves_delivery_messages() {
    let mut snapshot = Snapshot::default();
    snapshot.library.busy = true;
    snapshot.library.message = "Preparing zoom from the marketplace…".into();
    let (hits, labels) = render(snapshot.clone());
    assert!(!hits.contains(&command(Action::Import)));
    assert!(
        labels
            .iter()
            .any(|label| label == &snapshot.library.message)
    );
}

#[test]
fn import_action_keeps_keyboard_focus_at_narrow_widths() {
    let import = command(Action::Import);
    for width in [220.0, 400.0, 800.0] {
        let (hits, labels, _) = render_at(
            Snapshot::default(),
            &HashMap::new(),
            width,
            None,
            Some(import),
        );
        assert_eq!(hits.first(), Some(&import));
        assert!(hits.contains(&MenuAction::StartSignIn));
        assert!(hits.contains(&command(Action::Import)));
        assert!(labels.iter().any(|label| {
            label
                .chars()
                .filter(|character| !character.is_whitespace())
                .eq("Importmod…".chars())
        }));
    }
}

/// Supplies one card with a declared camera permission for interaction assertions.
fn installed(id: u64, name: &str) -> InstalledMod {
    InstalledMod {
        id,
        file: format!("{name}.wasm"),
        bytes: 2048,
        permissions: vec![Permission {
            applicable: true,
            name: "camera".into(),
            description: "Allows camera output.".into(),
            enabled: false,
            requested: Some(true),
            requested_allowed: false,
            requested_values: Vec::new(),
            sensitive: true,
        }],
        metadata: Default::default(),
    }
}

#[test]
fn local_mods_ignore_declared_update_sources_in_the_ui() {
    let mut snapshot = Snapshot::default();
    snapshot.library.installed = vec![installed(2, "local")];
    snapshot.library.installed[0].metadata.update_url =
        "https://github.com/example/zoom/releases/latest/download/zoom.wasm"
            .parse()
            .ok();
    snapshot.details_expanded = Some(2);
    snapshot
        .library
        .updates
        .push(launcher::mods::AvailableUpdate {
            id: 2,
            version: "1.1.0".into(),
            release_url: String::new(),
        });
    let (hits, labels) = render(snapshot);
    assert!(!hits.contains(&command(Action::Update(2))));
    assert!(!hits.contains(&command(Action::OpenUpdate(2))));
    assert!(
        !labels
            .iter()
            .any(|label| label.starts_with("Update available"))
    );
}

#[test]
fn downloadable_mod_update_button_installs_instead_of_opening_a_browser() {
    let mut snapshot = Snapshot::default();
    let mut item = installed(2, "zoom");
    item.file = format!("{}fixture.wasm", launcher::mods::MARKETPLACE_FILE_PREFIX);
    snapshot.library.installed.push(item);
    snapshot.details_expanded = Some(2);
    snapshot
        .library
        .updates
        .push(launcher::mods::AvailableUpdate {
            id: 2,
            version: "1.1.0".into(),
            release_url: String::new(),
        });
    let (hits, labels) = render(snapshot.clone());
    assert!(hits.contains(&command(Action::Update(2))));
    assert!(!hits.contains(&command(Action::OpenUpdate(2))));
    assert!(labels.iter().any(|label| label == "Update"));
    snapshot.library.update_progress = vec![launcher::mods::UpdateProgress::stage(
        2,
        launcher::mods::UpdatePhase::Downloading,
    )];
    snapshot.library.busy = true;
    let (hits, labels) = render(snapshot);
    assert!(!hits.contains(&command(Action::Update(2))));
    assert!(labels.iter().any(|label| label == "Downloading…"));
}

/// Paints the page and exposes its visible text and identity-scoped hit actions.
fn render(snapshot: Snapshot) -> (Vec<MenuAction>, Vec<String>) {
    let (hits, labels, _) = render_with(snapshot, &HashMap::new());
    (hits, labels)
}

/// Paints the page over ready menu artwork, also returning its nodes.
fn render_with(
    snapshot: Snapshot,
    artwork: &HashMap<String, IconRef>,
) -> (Vec<MenuAction>, Vec<String>, Vec<ui::UiNode>) {
    render_at(snapshot, artwork, 800.0, None, None)
}

/// Paints the same card at a chosen width with pointer or keyboard focus.
fn render_at(
    snapshot: Snapshot,
    artwork: &HashMap<String, IconRef>,
    width: f32,
    hovered: Option<MenuAction>,
    focused: Option<MenuAction>,
) -> (Vec<MenuAction>, Vec<String>, Vec<ui::UiNode>) {
    let mut view = MenuView::new(true, "Player".into());
    view.mods = Arc::new(snapshot);
    view.hovered = hovered;
    view.focused_action = focused;
    view.navigation_focus_visible = focused.is_some();
    render_view(view, artwork, width)
}

/// Paints the real Mods page with a caller-selected account state and viewport width.
fn render_view(
    view: MenuView,
    artwork: &HashMap<String, IconRef>,
    width: f32,
) -> (Vec<MenuAction>, Vec<String>, Vec<ui::UiNode>) {
    let (mut nodes, mut next, mut layouts) =
        (Vec::new(), 1, ui::TextLayoutCache::new(128, 1024 * 1024));
    let font = ui_engine::test_support::fixture_font();
    let metrics = ui_engine::text_metrics::TextMetrics::for_viewport(
        [1280, 720],
        ui::DpiScale::new(1.0).unwrap(),
        Some(2),
    );
    let hits = {
        let mut canvas = Canvas::new(&mut nodes, &mut next, &mut layouts, &font, metrics, 0, None);
        canvas.artwork = Some(artwork);
        let mut content = Content {
            canvas: &mut canvas,
            view: &view,
            span: [100.0, 100.0 + width],
            column_width: width,
            y: 100.0,
            translate: &|_| None,
            nested: false,
        };
        draw(&mut content).unwrap();
        std::mem::take(&mut canvas.hits)
    };
    let labels = nodes
        .iter()
        .filter_map(|node| match node.visual() {
            ui::UiVisual::Text { layout, .. } => Some(
                layout
                    .glyphs()
                    .iter()
                    .map(|glyph| glyph.codepoint)
                    .collect(),
            ),
            _ => None,
        })
        .collect();
    (
        hits.into_iter().map(|(action, _)| action).collect(),
        labels,
        nodes,
    )
}

#[test]
fn consent_offers_only_declared_requests_and_metadata_drives_warnings() {
    for sensitive in [false, true] {
        let mut item = installed(1, "zoom");
        item.permissions[0].sensitive = sensitive;
        let snapshot = Snapshot {
            library: Library {
                installed: vec![item],
                active: vec![ActiveMod {
                    id: 1,
                    status: Status::Running,
                }],
                ..Default::default()
            },
            details_expanded: Some(1),
            ..Default::default()
        };
        let (hits, labels) = render(snapshot.clone());
        assert!(hits.contains(&command(Action::AllowRequested(1))));
        assert!(labels.iter().any(|label| label == "This mod requests:"));
        assert!(
            labels
                .iter()
                .any(|label| label == if sensitive { "⚠ camera" } else { "camera" })
        );
        let (_, labels) = render(Snapshot {
            customizing: Some(1),
            ..snapshot.clone()
        });
        assert!(
            labels
                .iter()
                .any(|label| label == if sensitive { "⚠ camera" } else { "camera" })
        );
        let mut undeclared = snapshot;
        undeclared.library.installed[0].permissions[0].requested = None;
        let (hits, labels) = render(undeclared.clone());
        assert!(
            labels
                .iter()
                .any(|label| label == "This mod doesn't declare its permissions")
        );
        assert!(!hits.contains(&command(Action::AllowRequested(1))));
        let (hits, _) = render(Snapshot {
            customizing: Some(1),
            ..undeclared
        });
        assert!(!hits.contains(&command(Action::AllowRequested(1))));
    }
}

/// Consent names what a request is limited to, without opening Customize, for a first request
/// and for one an update adds.
#[test]
fn consent_names_what_a_request_is_limited_to() {
    for earlier_consent in [false, true] {
        let mut item = installed(1, "zoom");
        item.permissions[0].enabled = earlier_consent;
        item.permissions[0].requested_allowed = earlier_consent;
        item.permissions[0].requested_values = vec!["allowed".into()];
        let mut limited = installed(1, "zoom").permissions.remove(0);
        limited.name = "Commands".into();
        limited.requested_values = vec!["home".into(), "warp".into()];
        item.permissions.push(limited);
        let (_, labels) = render(Snapshot {
            library: Library {
                installed: vec![item],
                active: vec![ActiveMod {
                    id: 1,
                    status: Status::Running,
                }],
                ..Default::default()
            },
            details_expanded: Some(1),
            ..Default::default()
        });
        let named = |text: &str| labels.iter().any(|label| label == text);
        assert!(named("Commands: home, warp"), "{labels:?}");
        assert_eq!(named("camera: allowed"), !earlier_consent, "{labels:?}");
    }
}

#[test]
fn a_request_left_waiting_after_earlier_consent_is_flagged_and_approved_in_one_step() {
    let mut item = installed(1, "zoom");
    item.permissions[0].enabled = true;
    item.permissions[0].requested_allowed = true;
    let mut added = item.permissions[0].clone();
    added.name = "Render material".into();
    added.enabled = false;
    added.requested_allowed = false;
    added.sensitive = false;
    item.permissions.push(added);
    let snapshot = Snapshot {
        library: Library {
            installed: vec![item],
            active: vec![ActiveMod {
                id: 1,
                status: Status::Running,
            }],
            ..Default::default()
        },
        ..Default::default()
    };
    let (_, labels) = render(snapshot.clone());
    assert!(
        labels
            .iter()
            .any(|label| label == "Running · Review permissions")
    );
    let expanded = Snapshot {
        details_expanded: Some(1),
        ..snapshot
    };
    let (hits, labels) = render(expanded.clone());
    assert!(hits.contains(&command(Action::AllowRequested(1))));
    assert!(
        labels
            .iter()
            .any(|label| label == "Waiting for your approval:")
    );
    assert!(labels.iter().any(|label| label == "Render material"));
    assert!(!labels.iter().any(|label| label == "⚠ camera"));
    let mut approved = expanded;
    approved.library.installed[0].permissions[1].enabled = true;
    approved.library.installed[0].permissions[1].requested_allowed = true;
    let (hits, labels) = render(approved);
    assert!(!hits.contains(&command(Action::AllowRequested(1))));
    assert!(labels.iter().any(|label| label == "Running"));
    assert!(
        !labels
            .iter()
            .any(|label| label.contains("Review permissions"))
    );
    assert!(
        !labels
            .iter()
            .any(|label| label == "Waiting for your approval:")
    );
}

#[test]
fn customization_orders_requests_first_and_details_follow_hover_or_focus() {
    let mut item = installed(1, "zoom");
    let mut extra = item.permissions[0].clone();
    extra.name = "HUD".into();
    extra.description = "Draws the HUD.".into();
    extra.requested = Some(false);
    extra.sensitive = false;
    item.permissions.insert(0, extra);
    let snapshot = Snapshot {
        library: Library {
            installed: vec![item],
            ..Default::default()
        },
        details_expanded: Some(1),
        customizing: Some(1),
        ..Default::default()
    };
    let (hits, labels) = render(snapshot.clone());
    assert!(hits.contains(&command(Action::Permission(1, 1, true))));
    assert!(!hits.contains(&command(Action::Permission(1, 0, true))));
    assert!(hits.contains(&command(Action::GrantAll(1))));
    assert!(hits.contains(&command(Action::ShowAllPermissions(1))));
    assert!(!labels.iter().any(|label| label == "Allows camera output."));
    let action = Some(command(Action::Permission(1, 1, true)));
    for (hovered, focused) in [(action, None), (None, action)] {
        let (_, labels, _) = render_at(snapshot.clone(), &HashMap::new(), 800.0, hovered, focused);
        assert!(labels.iter().any(|label| label == "Allows camera output."));
        assert!(!labels.iter().any(|label| label == "Draws the HUD."));
    }
    let all = Snapshot {
        show_all_permissions: true,
        ..snapshot
    };
    let (hits, _) = render(all.clone());
    let order: Vec<_> = hits
        .into_iter()
        .filter_map(|action| match action {
            MenuAction::Mods(Action::Permission(_, index, _)) => Some(index),
            _ => None,
        })
        .collect();
    assert_eq!(order, [1, 0]);
    for (width, columns) in [(800.0, 2), (300.0, 1)] {
        let (_, labels, nodes) = render_at(all.clone(), &HashMap::new(), width, None, None);
        let bounds: Vec<_> = labels
            .iter()
            .zip(
                nodes
                    .iter()
                    .filter(|node| matches!(node.visual(), ui::UiVisual::Text { .. })),
            )
            .filter(|(label, _)| label.as_str() == "HUD" || label.as_str() == "⚠ camera")
            .map(|(_, node)| node.bounds())
            .collect();
        assert_eq!(bounds.len(), 2);
        assert_eq!(bounds[0].min().y() == bounds[1].min().y(), columns == 2);
    }
}

#[test]
fn marketplace_customization_offers_only_requested_permissions() {
    for enabled in [false, true] {
        let mut item = installed(
            1,
            &format!("{}11-fixture", launcher::mods::MARKETPLACE_FILE_PREFIX),
        );
        item.permissions[0].enabled = enabled;
        let snapshot = Snapshot {
            library: Library {
                installed: vec![item],
                ..Default::default()
            },
            details_expanded: Some(1),
            customizing: Some(1),
            ..Default::default()
        };
        let (hits, labels) = render(snapshot);
        assert!(hits.contains(&command(Action::Permission(1, 0, !enabled))));
        assert!(hits.contains(&command(Action::AllowRequested(1))));
        assert_eq!(hits.contains(&command(Action::RevokeAll(1))), enabled);
        assert!(!hits.contains(&command(Action::GrantAll(1))));
        assert!(!hits.contains(&command(Action::ShowAllPermissions(1))));
        assert!(!labels.iter().any(|label| label == "Show all permissions"));
    }
}

#[test]
fn bulk_permissions_grant_when_none_are_enabled_and_revoke_any_existing_grant() {
    for declared in [false, true] {
        for enabled in [false, true] {
            for busy in [false, true] {
                let mut item = installed(1, "zoom");
                item.permissions[0].requested = declared.then_some(true);
                let mut optional = item.permissions[0].clone();
                optional.name = "HUD".into();
                optional.requested = declared.then_some(false);
                optional.enabled = enabled;
                item.permissions.push(optional);
                let snapshot = Snapshot {
                    library: Library {
                        installed: vec![item],
                        busy,
                        ..Default::default()
                    },
                    details_expanded: Some(1),
                    customizing: Some(1),
                    ..Default::default()
                };
                for width in [800.0, 300.0] {
                    let (hits, labels, _) =
                        render_at(snapshot.clone(), &HashMap::new(), width, None, None);
                    let (label, action, absent_label, absent_action) = if enabled {
                        (
                            "Revoke all",
                            Action::RevokeAll(1),
                            "Grant all",
                            Action::GrantAll(1),
                        )
                    } else {
                        (
                            "Grant all",
                            Action::GrantAll(1),
                            "Revoke all",
                            Action::RevokeAll(1),
                        )
                    };
                    assert!(labels.iter().any(|text| text == label));
                    assert!(!labels.iter().any(|text| text == absent_label));
                    assert_eq!(hits.contains(&command(action)), !busy);
                    assert!(!hits.contains(&command(absent_action)));
                }
            }
        }
    }
}

/// Every native build exposes mod import without a feature availability branch.
#[test]
fn empty_library_offers_import() {
    let (hits, labels) = render(Snapshot::default());
    assert!(labels.iter().any(|label| label == "No mods installed"));
    assert!(hits.contains(&command(Action::Import)));
}

#[test]
fn header_activation_discloses_the_whole_card_and_hides_every_action_on_collapse() {
    let mut first = installed(1, "zoom");
    first.metadata.description = Some("The full zoom description.".into());
    first.metadata.authors = Some("Example Author".into());
    let mut snapshot = Snapshot {
        library: Library {
            installed: vec![first, installed(2, "minimap")],
            active: vec![ActiveMod {
                id: 1,
                status: Status::Running,
            }],
            ..Default::default()
        },
        ..Default::default()
    };
    for id in [1, 2] {
        let (hits, labels) = render(snapshot.clone());
        assert!(hits.contains(&command(Action::ReadMore(id))));
        assert!(
            !hits.iter().any(|action| matches!(action,
                MenuAction::Mods(action) if !matches!(action,
                    Action::Import | Action::ReloadAll | Action::ToggleActive
                    | Action::ToggleAvailable | Action::ReadMore(_)
                )
            )),
            "collapsed cards expose only their headers: {hits:?}"
        );
        assert!(!labels.iter().any(|label| label == "Customize"));
        assert!(
            !labels
                .iter()
                .any(|label| label == "The full zoom description.")
        );
        assert_eq!(snapshot.apply(Action::ReadMore(id)), None);
        let (hits, labels) = render(snapshot.clone());
        let toggle = if id == 1 {
            Action::Disable(id)
        } else {
            Action::Enable(id)
        };
        assert!(hits.contains(&command(toggle)));
        assert!(hits.contains(&command(Action::Remove(id))));
        assert!(hits.contains(&command(Action::Customize(id))));
        assert!(labels.iter().any(|label| label == "0 of 1 permissions"));
        if id == 1 {
            assert!(
                labels
                    .iter()
                    .any(|label| label == "The full zoom description.")
            );
            assert!(labels.iter().any(|label| label == "By Example Author"));
        }
        snapshot.apply(Action::ReadMore(id));
    }
}

#[test]
fn opening_another_card_closes_the_previous_card_across_groups() {
    let mut snapshot = Snapshot {
        library: Library {
            installed: vec![installed(1, "zoom"), installed(2, "minimap")],
            active: vec![ActiveMod {
                id: 1,
                status: Status::Running,
            }],
            ..Default::default()
        },
        ..Default::default()
    };
    for id in [1, 2, 1] {
        snapshot.apply(Action::ReadMore(id));
        let (hits, _) = render(snapshot.clone());
        assert!(hits.contains(&command(Action::Remove(id))));
        assert!(!hits.contains(&command(Action::Remove(3 - id))));
    }
}

#[test]
fn the_enabled_mod_is_the_active_card_with_its_status_and_controls() {
    let (first, second) = (installed(1, "zoom"), installed(2, "minimap"));
    let snapshot = Snapshot {
        library: Library {
            installed: vec![first.clone(), second.clone()],
            active: vec![ActiveMod {
                id: second.id,
                status: Status::Running,
            }],
            ..Library::default()
        },
        details_expanded: Some(second.id),
        customizing: Some(second.id),
        ..Snapshot::default()
    };
    let (hits, labels) = render(snapshot);
    for action in [
        Action::Import,
        Action::ReadMore(first.id),
        Action::ReadMore(second.id),
        Action::Disable(second.id),
        Action::Reload(second.id),
        Action::ReloadAll,
        Action::Permission(second.id, 0, true),
        Action::Remove(second.id),
    ] {
        assert!(hits.contains(&command(action)), "{action:?}");
    }
    assert!(!hits.contains(&command(Action::Enable(second.id))));
    assert!(!hits.contains(&command(Action::Remove(first.id))));
    for label in [
        "Active mods (1)",
        "My mods (1)",
        "Running · Review permissions",
        "Ready to enable",
    ] {
        assert!(labels.iter().any(|found| found == label), "{label}");
    }
}

#[test]
fn each_active_card_exposes_its_own_reload_permissions_and_reorder_direction() {
    for (id, move_action, missing_action) in [
        (1, Action::MoveDown(1), Action::MoveUp(1)),
        (2, Action::MoveUp(2), Action::MoveDown(2)),
    ] {
        let snapshot = Snapshot {
            library: Library {
                installed: vec![installed(1, "first"), installed(2, "second")],
                active: vec![
                    ActiveMod {
                        id: 1,
                        status: Status::Running,
                    },
                    ActiveMod {
                        id: 2,
                        status: Status::ReloadFailed("invalid component".into()),
                    },
                ],
                ..Default::default()
            },
            details_expanded: Some(id),
            customizing: Some(id),
            ..Default::default()
        };
        let (hits, labels) = render(snapshot);
        for action in [
            Action::Disable(id),
            Action::Reload(id),
            Action::Permission(id, 0, true),
            move_action,
        ] {
            assert!(hits.contains(&command(action)));
        }
        assert!(!hits.contains(&command(missing_action)));
        assert!(labels.iter().any(|label| label == "Active mods (2)"));
        if id == 2 {
            assert!(
                labels.iter().any(|label| label
                    == "Reload failed · previous instance running · Review permissions")
            );
            assert!(labels.iter().any(|label| label == "invalid component"));
        }
    }
}

#[test]
fn selecting_the_registered_mods_section_opens_its_controls() {
    let mut view = MenuView::new(true, "Player".into());
    view.settings.section = launcher::menu::settings_sections::SettingSection::Mods
        .definition()
        .index;
    let (_, hits, _) = paint(HashMap::new(), |canvas| {
        super::super::draw(
            canvas,
            &view,
            [1280.0, 720.0],
            &|_| None,
            None,
            &mut Default::default(),
        )
        .unwrap();
    });
    assert!(
        hits.iter()
            .any(|(action, _)| *action == command(Action::Import))
    );
}

#[test]
fn declared_metadata_names_the_card_and_its_icon_replaces_the_placeholder() {
    let mut item = installed(3, "zoom-plus");
    item.metadata = ui::mod_metadata::ModMetadata {
        name: Some("Zoom Plus".into()),
        description: Some("Smooth zoom on any key.".into()),
        version: Some("v1.2.0".into()),
        authors: Some("Alex".into()),
        licenses: Some("MIT".into()),
        icon: Some(Arc::from([0u8].as_slice())),
        update_repository: None,
        update_url: None,
        revision_update: None,
    };
    let artwork = HashMap::from([(
        item.icon_key().unwrap(),
        IconRef {
            color_mask: None,
            page: 9,
            uv: [0, 0, 32, 32],
            glint: false,
        },
    )]);
    let snapshot = Snapshot {
        library: Library {
            installed: vec![item.clone()],
            ..Library::default()
        },
        details_expanded: Some(item.id),
        ..Snapshot::default()
    };
    let (_, labels, nodes) = render_with(snapshot, &artwork);
    for label in [
        "Zoom Plus",
        "Ready to enable · v1.2.0",
        "Smooth zoom on any key.",
        "By Alex",
        "zoom-plus.wasm · 2.0 KB · MIT",
    ] {
        assert!(
            labels.iter().any(|found| found == label),
            "{label}: {labels:?}"
        );
    }
    assert!(!labels.iter().any(|label| label == "zoom-plus"));
    assert!(nodes.iter().any(|node| matches!(
        node.visual(),
        ui::UiVisual::Sprite {
            texture_page: 9,
            ..
        }
    )));
}

#[test]
fn update_progress_shows_download_stats_and_distinguishes_installing_from_reloading() {
    use launcher::mods::{UpdatePhase, UpdateProgress};
    for phase in [
        UpdatePhase::Downloading,
        UpdatePhase::Verifying,
        UpdatePhase::Installing,
        UpdatePhase::Reloading,
    ] {
        let mut snapshot = Snapshot::default();
        let mut item = installed(2, "zoom");
        item.file = format!("{}fixture.wasm", launcher::mods::MARKETPLACE_FILE_PREFIX);
        snapshot.library.installed.push(item);
        snapshot.details_expanded = Some(2);
        let mut progress = UpdateProgress::stage(2, phase);
        if phase == UpdatePhase::Downloading {
            progress.received_bytes = 512 * 1024;
            progress.total_bytes = 1024 * 1024;
            progress.bytes_per_sec = Some(256 * 1024);
            progress.eta_secs = Some(2);
        }
        snapshot.library.update_progress.push(progress);
        snapshot.library.busy = true;
        // Runtime reload progress remains visible after the newer-version offer has cleared.
        let (hits, labels) = render(snapshot);
        assert!(!hits.contains(&command(Action::Update(2))));
        assert!(labels.iter().any(|label| label.contains(phase.label())));
        assert_eq!(
            labels.iter().any(|label| label.contains("50%")),
            phase == UpdatePhase::Downloading
        );
        assert_eq!(
            labels
                .iter()
                .any(|label| label.contains("0.25MB/s") && label.contains("2s left")),
            phase == UpdatePhase::Downloading
        );
    }
}

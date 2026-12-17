use launcher::menu::{
    MenuAction, MenuView,
    shader_catalog::{Action, Category, Device, PackId, Page, Preview, PreviewLoad},
};
use ui_engine::engine::screen::PaintError;

use super::{
    super::{
        paint::Canvas,
        theme,
        widgets::{self, Variant},
    },
    Content, resources, services,
};

/// Draws discovery and detail inside the existing Settings scroll view.
pub(super) fn draw(content: &mut Content<'_, '_>, page: Page) -> Result<(), PaintError> {
    match page {
        Page::Library => unreachable!(),
        Page::Discover(category) => {
            content.heading(
                "Discover shaders",
                "Browse Java shader packs by their creators’ intended style.",
            )?;
            let categories = Category::ALL.map(|item| {
                (
                    item.label(),
                    if item == category {
                        Variant::Primary
                    } else {
                        Variant::Secondary
                    },
                    Some(MenuAction::ShaderCatalog(Action::Discover(item))),
                )
            });
            resources::actions(content, &categories)?;
            content.y += content.canvas.r(1.6);
            for id in PackId::ALL.into_iter().filter(|id| id.matches(category)) {
                let pack = id.pack();
                services::action_row_text(
                    content,
                    pack.name,
                    pack.summary,
                    "Details",
                    Some(MenuAction::ShaderCatalog(Action::Detail(category, id))),
                )?;
            }
            resources::actions(
                content,
                &[(
                    "Installed shaders",
                    Variant::Secondary,
                    Some(MenuAction::ShaderCatalog(Action::Library)),
                )],
            )
        }
        Page::Detail(category, id) => detail(content, category, id),
    }
}

/// Draws creator details, the current GPU prerequisite, and the permitted acquisition option.
fn detail(content: &mut Content<'_, '_>, category: Category, id: PackId) -> Result<(), PaintError> {
    let view = content.view;
    let pack = id.pack();
    content.heading(pack.name, &format!("By {}. {}", pack.creator, pack.summary))?;
    let device = match view.shader_catalog.device {
        Device::Unknown => "GPU requirements could not be checked.",
        Device::Blocked => "This GPU does not meet Cinnabar’s shader renderer requirements.",
        Device::MeetsMinimum => "This GPU meets the shader renderer’s storage-buffer requirement.",
    };
    content.label_text("Device compatibility", device)?;
    resources::caption(
        content,
        "This pack’s compatibility and frame rate are unverified in Cinnabar.",
    )?;
    let creator = (
        "Creator download",
        Variant::Secondary,
        Some(MenuAction::ShaderCatalog(Action::Creator(id, false))),
    );
    let gallery = (
        "Creator gallery",
        Variant::Secondary,
        Some(MenuAction::ShaderCatalog(Action::Creator(id, true))),
    );
    if let Some(release) = pack.release {
        resources::caption(
            content,
            &format!("Release {} · {}", release.version, release.license),
        )?;
        let installed = view
            .shader_packs
            .iter()
            .position(|name| name == release.filename);
        let installing = view.shader_catalog.installing == Some(id);
        let text = if installed.is_some() {
            "File in library".to_owned()
        } else if installing {
            "Downloading…".to_owned()
        } else {
            "Install shader".to_owned()
        };
        let can_install = installed.is_none() && !view.shader_pack_importing;
        resources::actions(
            content,
            &[
                (
                    &text,
                    Variant::Primary,
                    can_install.then_some(MenuAction::ShaderCatalog(Action::Install(id))),
                ),
                gallery,
                creator,
            ],
        )?;
        content.y += content.canvas.r(1.2);
        if let Some(index) = installed.and_then(|index| u16::try_from(index).ok()) {
            compare_button(content, index)?;
        } else {
            resources::caption(
                content,
                "Install the pack to compare it with shaders off in your world.",
            )?;
        }
    } else {
        resources::actions(content, &[creator, gallery])?;
        content.y += content.canvas.r(1.2);
        resources::caption(
            content,
            "Download the shader ZIP, then import it in Installed shaders to compare in your world.",
        )?;
    }
    resources::actions(
        content,
        &[(
            "Back to Discover",
            Variant::Secondary,
            Some(MenuAction::ShaderCatalog(Action::Discover(category))),
        )],
    )
}

/// Resolves the comparison action for a library entry on the current screen.
pub(super) fn compare_action(view: &MenuView, index: u16) -> Option<MenuAction> {
    (view.over_world
        && view.shader_catalog.device != Device::Blocked
        && !view.shader_pack_importing
        && view.shader_pack_removing.is_none())
    .then_some(MenuAction::ShaderCatalog(Action::Compare(
        index,
        view.shader_packs_revision,
    )))
}

/// Offers comparison when the settings are over a world and the renderer can be used.
pub(super) fn compare_button(content: &mut Content<'_, '_>, index: u16) -> Result<(), PaintError> {
    let view = content.view;
    if !view.over_world {
        return resources::caption(
            content,
            "Open Shaders in a world to compare before and after.",
        );
    }
    if view.shader_catalog.device == Device::Blocked {
        return Ok(());
    }
    let action = compare_action(view, index);
    resources::actions(content, &[("Compare in world", Variant::Primary, action)])?;
    content.y += content.canvas.r(1.2);
    Ok(())
}

/// Leaves the gameplay camera visible while the player compares the two renderers.
pub(super) fn preview(
    canvas: &mut Canvas<'_>,
    view: &MenuView,
    size: [f32; 2],
    preview: Preview,
) -> Result<(), PaintError> {
    let [width, height] = size;
    let scale = (width / canvas.r(36.0)).min(1.0);
    canvas.with_scale(scale, |canvas| {
        canvas.capture_focus = true;
        let name = launcher::menu::shader_pack_status::pack_label(
            &view.shader_packs[usize::from(preview.index)],
        );
        let status = if !preview.after {
            "Before · Shaders off"
        } else {
            match preview.load {
                PreviewLoad::Loading => "Loading shader…",
                PreviewLoad::Ready => "After · Shader on",
                PreviewLoad::Failed => "Shader could not load",
            }
        };
        let pad = canvas.r(1.2);
        let panel_width = (width - 2.0 * pad).min(canvas.r(56.0));
        let left = (width - panel_width) / 2.0;
        let right = left + panel_width;
        let text = format!("{name} · {status}");
        let text_width = panel_width - 2.0 * pad;
        let text_height = canvas.measure_height(&text, text_width, theme::CAPTION)?;
        let bottom = height - pad;
        let button_top = bottom - pad - canvas.r(4.8);
        let top = button_top - text_height - 2.0 * pad;
        let panel = [left, top, right, bottom];
        let region = canvas.begin_focus_region(crate::focus::SCREEN, panel, None, false)?;
        canvas.fill(panel, theme::NEUTRAL.fill)?;
        canvas.frame(panel, theme::EDGE, theme::BORDER)?;
        canvas.text(
            &text,
            [left + pad, top + pad],
            text_width,
            theme::CAPTION,
            theme::TEXT,
            false,
        )?;
        let buttons = [
            ("Before", !preview.after, Action::ShowShader(false)),
            ("After", preview.after, Action::ShowShader(true)),
            ("Done", false, Action::EndCompare),
        ];
        let gap = canvas.r(0.8);
        let cell = (text_width - 2.0 * gap) / 3.0;
        for (index, (label, active, action)) in buttons.into_iter().enumerate() {
            let x = left + pad + index as f32 * (cell + gap);
            widgets::button(
                canvas,
                view,
                [x, button_top, x + cell, bottom - pad],
                if active {
                    Variant::Primary
                } else {
                    Variant::Secondary
                },
                label,
                Some(MenuAction::ShaderCatalog(action)),
            )?;
        }
        canvas.end_focus_region(region);
        Ok(())
    })
}

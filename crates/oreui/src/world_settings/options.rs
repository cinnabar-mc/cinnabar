//! Catalog-driven controls and pack lists shared by world creation and editing.

use super::*;
use launcher::local_worlds::options::{Control, WorldOption as O};
use launcher::local_worlds::packs::WorldPack;
use launcher::menu::settings_options::notes::simulation_distance;
use launcher::menu::worlds_tab::PackRowControls;

/// Paints every available option in the selected tab and returns the content's bottom.
pub(super) fn draw(
    canvas: &mut Canvas<'_>,
    view: &MenuView,
    local_view: &WorldsView,
    area: Bounds,
    mut y: f32,
    editing: bool,
) -> Result<f32, PaintError> {
    if let Some(error) = local_view.form_error {
        y = caption(canvas, error, area, y)? + space(canvas, 1);
    }
    let options = local_view
        .edit
        .as_ref()
        .filter(|_| editing)
        .map_or(&local_view.create.options, |edit| &edit.options);
    if local_view.tab == Tab::Experiments {
        y = sections::row(canvas, area, y, |canvas, inner| {
            caption(
                canvas,
                "Experiments can break your world. Save a backup before you continue. Enabled experiments are locked once saved.",
                inner,
                inner[1],
            )
        })?;
    }
    for &id in O::ALL {
        let definition = id.definition();
        if definition.tab != local_view.tab
            || !local_view.option_supported(id)
            || (editing && definition.creation_only)
        {
            continue;
        }
        y = sections::row(canvas, area, y, |canvas, inner| {
            let enabled = !local_view.busy && options.editable(id, editing);
            match definition.control {
                Control::Toggle => {
                    let width = canvas.r(7.6);
                    let end = label(
                        canvas,
                        definition.label,
                        [inner[0], inner[1], inner[2] - width, inner[3]],
                        inner[1],
                    )?;
                    let action = local(A::Option(id, 1 - options.get(id)));
                    let height = canvas.r(3.2);
                    let bottom = end.max(inner[1] + height);
                    super::super::settings::controls::toggle_control(
                        canvas,
                        view,
                        [inner[2] - canvas.r(6.4), (inner[1] + bottom - height) * 0.5],
                        options.enabled(id),
                        action,
                        enabled,
                    )?;
                    if enabled {
                        canvas.hit(action, [inner[0], inner[1], inner[2], bottom])?;
                    }
                    if id == O::ActivateCheats {
                        caption(
                            canvas,
                            "Changing a cheat setting activates cheats. Achievements stay disabled once cheats are used.",
                            inner,
                            bottom + space(canvas, 1),
                        )
                    } else {
                        Ok(bottom)
                    }
                }
                Control::Choice(choices) => {
                    let y = label(canvas, definition.label, inner, inner[1])?;
                    let choices: Vec<_> = choices
                        .iter()
                        .map(|choice| {
                            (
                                choice.label,
                                local(A::Option(id, choice.value)),
                                options.get(id) == choice.value,
                            )
                        })
                        .collect();
                    let height = choice_height(canvas, inner, &choices)?;
                    segmented(canvas, view, [inner[0], y, inner[2], y + height], &choices)?;
                    Ok(y + height)
                }
                Control::Number { min, max } => {
                    let y = label(canvas, definition.label, inner, inner[1])?;
                    let bounds = [inner[0], y, inner[2], y + canvas.r(FIELD)];
                    let value = local_view
                        .option_text
                        .get(&id)
                        .cloned()
                        .unwrap_or_else(|| options.get(id).to_string());
                    text_field_on_panel(
                        canvas,
                        view,
                        bounds,
                        &value,
                        "",
                        view.field == Some(MenuField::WorldOption(id)),
                        enabled.then_some(local(A::OptionField(id))),
                    )?;
                    let valid = value.parse().is_ok_and(|value| id.accepts(value));
                    let range = format!("{min}–{max}");
                    let note = (id == O::SimulationDistance)
                        .then(|| value.parse().ok().and_then(simulation_distance))
                        .flatten();
                    caption(
                        canvas,
                        &if valid && id == O::GenerationThreads {
                            format!("{range}. 0 picks a number for this device.")
                        } else if valid && let Some(note) = note {
                            format!("{range}. {}", note.text)
                        } else if valid {
                            range
                        } else {
                            format!("Enter a number in the range {range}")
                        },
                        inner,
                        bounds[3] + space(canvas, 1),
                    )
                }
            }
        })?;
    }
    Ok(y)
}

/// Paints the resource or behaviour pack tab: the packs the world carries, or will be created with,
/// in server order, with controls to add, reorder and remove them. Returns the content's bottom.
pub(super) fn draw_packs(
    canvas: &mut Canvas<'_>,
    view: &MenuView,
    local_view: &WorldsView,
    area: Bounds,
    tab: Tab,
    editing: bool,
) -> Result<f32, PaintError> {
    let Some(kind) = tab.pack_kind() else {
        return Ok(area[1]);
    };
    let enabled = !local_view.busy && local_view.packs.is_some();
    let mut y = sections::row(canvas, area, area[1], |canvas, inner| {
        let b = [inner[0], inner[1], inner[2], inner[1] + canvas.r(CONTROL)];
        button(
            canvas,
            view,
            b,
            Variant::Primary,
            &format!("Add {}", kind.noun()),
            enabled.then_some(local(A::AddPack(kind))),
        )?;
        let note = if editing {
            "Choose a .mcpack, .mcaddon or .zip file. Add-ons install all included packs. The first pack has the highest priority. Changes apply when the world opens."
        } else {
            "Choose a .mcpack, .mcaddon or .zip file. Each add-on installs all included packs when you create the world. The first pack has the highest priority."
        };
        caption(canvas, note, inner, b[3] + space(canvas, 1))
    })?;
    if let Some(error) = &local_view.pack_error {
        y = sections::row(canvas, area, y, |canvas, inner| {
            Ok(inner[1]
                + canvas.text(
                    error,
                    [inner[0], inner[1]],
                    inner[2] - inner[0],
                    CAPTION,
                    DESTRUCTIVE.fill,
                    false,
                )?)
        })?;
    }
    let Some(packs) = &local_view.packs else {
        // A failed read has said why above; "Loading" would never end.
        if local_view.pack_error.is_some() {
            return Ok(y);
        }
        return sections::row(canvas, area, y, |canvas, inner| {
            caption(canvas, "Loading packs…", inner, inner[1])
        });
    };
    let options = local_view
        .edit
        .as_ref()
        .filter(|_| editing)
        .map_or(&local_view.create.options, |edit| &edit.options);
    if packs.needs_beta_apis && !options.enabled(O::BetaApis) {
        y = sections::row(canvas, area, y, |canvas, inner| {
            caption(
                canvas,
                "A pack requires Beta APIs. Turn on Beta APIs in Experiments to run its scripts.",
                inner,
                inner[1],
            )
        })?;
    }
    let list = packs.list(kind);
    if list.is_empty() {
        return sections::row(canvas, area, y, |canvas, inner| {
            let text = if editing {
                format!("This world has no {}s.", kind.noun())
            } else {
                format!("No {}s added.", kind.noun())
            };
            caption(canvas, &text, inner, inner[1])
        });
    }
    if editing && list.iter().any(|pack| pack.external) {
        y = sections::row(canvas, area, y, |canvas, inner| {
            caption(
                canvas,
                "Packs marked not stored are only listed by this world. Find in Minecraft copies one from the game's pack folders; Add takes a pack file instead.",
                inner,
                inner[1],
            )
        })?;
    }
    for (index, pack) in list.iter().enumerate() {
        let controls = PackRowControls::of(kind, index, list);
        y = sections::row(canvas, area, y, |canvas, inner| {
            pack_row(canvas, view, inner, pack, controls, enabled)
        })?;
    }
    Ok(y)
}

/// One pack: its name and details, with its move and remove buttons at the right.
fn pack_row(
    canvas: &mut Canvas<'_>,
    view: &MenuView,
    inner: Bounds,
    pack: &WorldPack,
    controls: PackRowControls,
    enabled: bool,
) -> Result<f32, PaintError> {
    let gap = canvas.r(0.8);
    let height = canvas.r(CONTROL);
    let mut buttons = Vec::new();
    // Only a pack the world does not hold has one, leaving the other buttons where they are.
    if controls.find.is_some() {
        buttons.push((
            "Find in Minecraft",
            Variant::Primary,
            controls.find,
            canvas.r(16.0),
        ));
    }
    buttons.extend([
        ("Up", Variant::Neutral, controls.earlier, canvas.r(5.6)),
        ("Down", Variant::Neutral, controls.later, canvas.r(7.2)),
        (
            "Remove",
            Variant::Destructive,
            Some(controls.remove),
            canvas.r(9.6),
        ),
    ]);
    let total: f32 = buttons.iter().map(|(.., width)| width + gap).sum();
    let text = [inner[0], inner[1], inner[2] - total, inner[3]];
    let mut end = label(canvas, &pack.name, text, inner[1])?;
    let detail = if pack.external {
        format!("Version {} · not stored in this world", pack.version_text())
    } else if pack.description.is_empty() {
        format!("Version {}", pack.version_text())
    } else {
        format!("Version {} · {}", pack.version_text(), pack.description)
    };
    end = end.max(caption(canvas, &detail, text, end - space(canvas, 1))?);
    let top = inner[1] + ((end - inner[1]) - height).max(0.0) * 0.5;
    let mut x = inner[2];
    for (label, variant, action, width) in buttons.into_iter().rev() {
        x -= width;
        let b = [x, top, x + width, top + height];
        x -= gap;
        // A move that has nowhere to go still takes its place, dimmed, so the buttons stay put.
        button(
            canvas,
            view,
            b,
            variant,
            label,
            action.filter(|_| enabled).map(local),
        )?;
    }
    end = end.max(top + height);
    if let Some(action) = controls.subpack {
        let y = end + gap;
        button(
            canvas,
            view,
            [inner[0], y, inner[2], y + height],
            Variant::Neutral,
            &format!("Subpack: {}  ›", pack.subpack_name()),
            enabled.then_some(local(action)),
        )?;
        end = y + height;
    }
    Ok(end)
}

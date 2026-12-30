use super::{
    BODY, Bounds, Canvas, EDGE, MenuAction, MenuView, PaintError, TEXT, Translate, localization,
    theme,
};
use launcher::menu::settings_options::layout::{SettingsFilter, VideoTab};

pub(super) fn search_bar(
    canvas: &mut Canvas<'_>,
    view: &MenuView,
    bounds: Bounds,
    translate: Translate<'_>,
) -> Result<(), PaintError> {
    let filters = [SettingsFilter::Favorites, SettingsFilter::Modified];
    let modified = view.modified_total();
    let labels = [
        localization::word(
            SettingsFilter::Favorites.label(),
            view.settings_options.language(),
            translate,
        ),
        super::reset::modified_label(modified, view, translate),
    ];
    let mut widths = [
        canvas.measure(&labels[0], BODY)? + canvas.r(3.2),
        canvas.measure(&labels[1], BODY)? + canvas.r(3.2),
    ];
    let gap = canvas.r(0.6);
    let compact = bounds[2] - bounds[0] - widths.iter().sum::<f32>() - gap * 2.0 < canvas.r(26.0);
    let count = if compact && modified > 0 {
        modified.to_string()
    } else {
        String::new()
    };
    if compact {
        widths = [canvas.r(4.8); 2];
        widths[1] += canvas.measure(&count, BODY)?;
    }
    let mut x = bounds[2] - widths.iter().sum::<f32>() - gap * 2.0;
    super::search::field(
        canvas,
        view,
        [bounds[0], bounds[1], x, bounds[3]],
        translate,
    )?;
    for (filter, (label, width)) in filters.into_iter().zip(labels.into_iter().zip(widths)) {
        x += gap;
        tab(
            canvas,
            view,
            [x, bounds[1], x + width, bounds[3]],
            if compact { "" } else { &label },
            MenuAction::SettingsFilter(filter),
            view.settings.filter == filter,
        )?;
        x += width;
    }
    // Beside the icon that stands for the filter's name.
    canvas.text_line_vertically_centred(
        &count,
        [x - widths[1] + canvas.r(3.8), bounds[1], x, bounds[3]],
        BODY,
        TEXT,
    )?;
    Ok(())
}

pub(super) fn tabs(
    canvas: &mut Canvas<'_>,
    view: &MenuView,
    bounds: Bounds,
    translate: Translate<'_>,
) -> Result<f32, PaintError> {
    let labels = VideoTab::ALL
        .map(|tab| localization::word(tab.label(), view.settings_options.language(), translate));
    let widths = labels
        .iter()
        .map(|label| canvas.measure(label, BODY))
        .collect::<Result<Vec<_>, _>>()?;
    let width = bounds[2] - bounds[0];
    let per_row = if widths.iter().sum::<f32>() + canvas.r(9.6) > width {
        3
    } else {
        labels.len()
    };
    let height = canvas.r(4.6);
    let mut y = bounds[1];
    for (row, chunk) in widths.chunks(per_row).enumerate() {
        let sum = chunk.iter().sum::<f32>();
        let pad = (width - sum).max(0.0) / chunk.len() as f32;
        let mut x = bounds[0];
        for (column, w) in chunk.iter().enumerate() {
            let i = row * per_row + column;
            let next = x + w * (width / sum.max(width)) + pad;
            let item = VideoTab::ALL[i];
            tab(
                canvas,
                view,
                [x, y, next, y + height],
                &labels[i],
                MenuAction::SettingsTab(item),
                view.settings.video_tab == item,
            )?;
            if view.tab_awaits_restart(item) {
                super::restart::dot(canvas, [next - canvas.r(1.0), y + canvas.r(1.0)])?;
            }
            x = next;
        }
        y += height;
    }
    Ok(y)
}

fn tab(
    canvas: &mut Canvas<'_>,
    view: &MenuView,
    b: Bounds,
    label: &str,
    action: MenuAction,
    selected: bool,
) -> Result<(), PaintError> {
    let state = canvas.interaction(view, Some(action));
    let role = if selected {
        theme::PRIMARY_ROLE
    } else {
        theme::NEUTRAL80
    };
    canvas.fill(
        b,
        if state.pressed {
            role.pressed
        } else if state.hovered {
            role.hovered
        } else {
            role.fill
        },
    )?;
    canvas.frame(
        b,
        EDGE,
        if state.focused {
            theme::OUTLINE
        } else {
            theme::BORDER
        },
    )?;
    if selected {
        canvas.fill(
            [
                b[0] + canvas.r(EDGE),
                b[3] - canvas.r(0.5),
                b[2] - canvas.r(EDGE),
                b[3] - canvas.r(EDGE),
            ],
            theme::SUCCESS_TINT,
        )?;
    }
    if label.is_empty() {
        use crate::icons::{self, Icon};
        let icon = match action {
            MenuAction::SettingsFilter(SettingsFilter::Favorites) => Icon::StarFilled,
            _ => Icon::Reload,
        };
        let square = canvas.r(4.8).min(b[2] - b[0]);
        icons::draw_centred(canvas, icon, [b[0], b[1], b[0] + square, b[3]], TEXT)?;
    } else {
        let width = b[2] - b[0] - canvas.r(0.8);
        if canvas.measure(label, BODY)? <= width {
            canvas.text_centred(label, b, BODY, TEXT, false)?;
        } else if canvas.measure(label, theme::CAPTION)? <= width {
            canvas.text_centred(label, b, theme::CAPTION, TEXT, false)?;
        } else {
            canvas.text_line_vertically_centred(
                label,
                [b[0] + canvas.r(0.4), b[1], b[2] - canvas.r(0.4), b[3]],
                theme::CAPTION,
                TEXT,
            )?;
        }
    }
    canvas.hit(action, b)
}

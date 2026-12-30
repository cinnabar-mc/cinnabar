//! Slider stops, marks and readouts, shared by the rows that draw them and the input that
//! changes them.

use super::{
    FRAME_RATE_UNLIMITED, MAX_FIXED_FRAME_RATE, MIN_FIXED_FRAME_RATE, SettingId, SettingsOptions,
    frame_rate_label, full_detail_label,
};
use render_api::far_terrain::{FULL_DETAIL_STEP_CHUNKS, MAX_FULL_DETAIL_CHUNKS};

/// The template around a frame-rate cap; English, and also its localization key.
pub const FRAME_RATE_FORMAT: &str = "%s FPS";
/// Shown under a readout while a number is typed into it; also a localization key.
pub const TYPED_RANGE: &str = "Enter a number from %1$s to %2$s.";
/// One digit more than the largest number a readout accepts, so that a larger one can be typed
/// and then limited.
pub const MAX_TYPED_BYTES: usize = 4;

/// Common display rates. Any other cap can still be typed and is kept.
const FRAME_RATE_STOPS: [i32; 9] = [
    30,
    60,
    120,
    144,
    165,
    240,
    360,
    MAX_FIXED_FRAME_RATE,
    FRAME_RATE_UNLIMITED,
];
/// The Render Distance slider stops at every chunk but marks only these multiples.
const RENDER_DISTANCE_MARK_CHUNKS: i32 = 32;

/// `key`'s built-in French.
pub fn french(key: &str) -> Option<&'static str> {
    Some(match key {
        FRAME_RATE_FORMAT => "%s IPS",
        TYPED_RANGE => "Saisissez un nombre de %1$s à %2$s.",
        _ => return None,
    })
}

/// Text around `id`'s number, with `%s` in its place; a localization key.
pub const fn number_format(id: SettingId) -> &'static str {
    match id {
        SettingId::FieldOfView => "%s°",
        SettingId::RenderDistance | SettingId::CloudDistance | SettingId::FullDetailDistance => {
            "options.renderDistanceFormat"
        }
        SettingId::MaxFramerate => FRAME_RATE_FORMAT,
        SettingId::Msaa => "%sx",
        _ => "options.percent.format",
    }
}

/// Puts `number` into a translated [`number_format`].
pub fn format_number(format: &str, number: i32) -> String {
    format.replace("%s", &number.to_string()).replace("%%", "%")
}

/// How many shown units one saved unit of `id` is.
const fn shown_scale(id: SettingId) -> i32 {
    match id {
        SettingId::ChatFontSize => 10,
        _ => 1,
    }
}

/// What `id`'s readout shows for `value`: its number and unit, or a word such as Unlimited.
pub fn slider_label(
    id: SettingId,
    value: i32,
    vsync: bool,
    word: &dyn Fn(&str) -> String,
) -> String {
    let format = |value| format_number(&word(number_format(id)), value * shown_scale(id));
    match id {
        SettingId::MaxFramerate => frame_rate_label(value, vsync, word),
        SettingId::FullDetailDistance => full_detail_label(value, &format),
        SettingId::Msaa if value <= 1 => word("Off"),
        _ => format(value),
    }
}

/// The smallest and largest numbers `id`'s readout accepts.
pub const fn typed_range(id: SettingId) -> [i32; 2] {
    match id {
        SettingId::MaxFramerate => [MIN_FIXED_FRAME_RATE, MAX_FIXED_FRAME_RATE],
        SettingId::FullDetailDistance => [
            FULL_DETAIL_STEP_CHUNKS as i32,
            MAX_FULL_DETAIL_CHUNKS as i32,
        ],
        SettingId::GuiScale => [
            ui::GuiScalePercent::MIN as i32,
            ui::GuiScalePercent::MAX as i32,
        ],
        _ => {
            let option = id.definition();
            let scale = shown_scale(id);
            [option.min * scale, option.max * scale]
        }
    }
}

/// The number typing starts from; empty while the readout shows a word.
pub fn typed_text(id: SettingId, value: i32) -> String {
    let number = value * shown_scale(id);
    let [least, most] = typed_range(id);
    if (least..=most).contains(&number) {
        number.to_string()
    } else {
        String::new()
    }
}

/// The value that `text` sets: its number limited to the readout's range and moved to the nearest
/// step. `None` when `text` holds no number.
pub fn typed_value(id: SettingId, text: &str) -> Option<i32> {
    let [least, most] = typed_range(id);
    let number = text.trim().parse::<i32>().ok()?.clamp(least, most);
    let scale = shown_scale(id);
    let value = (number + scale / 2) / scale;
    let option = id.definition();
    Some(match id {
        SettingId::GuiScale | SettingId::Msaa => value,
        _ => option.min + (value - option.min + option.step / 2) / option.step * option.step,
    })
}

/// Where `value` sits among evenly spaced `stops`, from 0 to 1. A value between two stops keeps
/// its place between them.
pub fn slider_fraction(stops: &[i32], value: i32) -> f32 {
    let Some(last) = stops.len().checked_sub(1).filter(|last| *last > 0) else {
        return 0.0;
    };
    let above = stops.partition_point(|stop| *stop <= value);
    let position = if above == 0 {
        0.0
    } else if above > last {
        last as f32
    } else {
        let [low, high] = [stops[above - 1], stops[above]];
        (above - 1) as f32 + (value - low) as f32 / (high - low) as f32
    };
    position / last as f32
}

/// Where `id`'s slider draws marks between its ends: each stop of a short list, or round
/// distances where marks at every stop would run together.
pub fn slider_marks(id: SettingId, stops: &[i32]) -> Vec<f32> {
    stops
        .iter()
        .filter(|stop| match id {
            SettingId::MaxFramerate => true,
            SettingId::RenderDistance => **stop % RENDER_DISTANCE_MARK_CHUNKS == 0,
            _ => false,
        })
        .map(|stop| slider_fraction(stops, *stop))
        .filter(|fraction| *fraction > 0.0 && *fraction < 1.0)
        .collect()
}

impl SettingsOptions {
    /// The values `id`'s slider stops at, in order.
    pub fn slider_stops(&self, id: SettingId) -> Vec<i32> {
        let option = id.definition();
        match id {
            SettingId::Msaa => self
                .anti_aliasing_support
                .counts()
                .map(|samples| samples as i32)
                .collect(),
            SettingId::MaxFramerate => FRAME_RATE_STOPS.to_vec(),
            _ => (option.min..=option.max)
                .step_by(option.step as usize)
                .collect(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::{SETTINGS_OPTIONS, SettingKind};
    use super::*;

    fn sliders() -> impl Iterator<Item = SettingId> {
        SETTINGS_OPTIONS
            .iter()
            .filter(|option| matches!(option.kind, SettingKind::Slider))
            .map(|option| option.id)
            .chain([SettingId::GuiScale])
    }

    /// Marks at all 251 stops once drew the rail as a solid bar.
    #[test]
    fn render_distance_keeps_every_stop_but_marks_only_round_distances() {
        let id = SettingId::RenderDistance;
        let stops = SettingsOptions::default().slider_stops(id);
        let option = id.definition();
        assert_eq!(stops, (option.min..=option.max).collect::<Vec<_>>());
        assert_eq!(stops.len(), 251);
        let marks = slider_marks(id, &stops);
        assert_eq!(marks.len(), 7);
        for pair in marks.windows(2) {
            assert!(pair[1] - pair[0] > 0.1, "{marks:?}");
        }
    }

    #[test]
    fn frame_rate_stops_are_ordered_and_other_caps_sit_between_them() {
        let id = SettingId::MaxFramerate;
        let mut options = SettingsOptions::default();
        let stops = options.slider_stops(id);
        assert!(stops.windows(2).all(|pair| pair[0] < pair[1]));
        assert_eq!(stops.last(), Some(&FRAME_RATE_UNLIMITED));
        assert_eq!(slider_fraction(&stops, 1), 0.0);
        assert_eq!(slider_fraction(&stops, FRAME_RATE_UNLIMITED), 1.0);
        let [low, typed, high] = [60, 100, 120].map(|cap| slider_fraction(&stops, cap));
        assert!(low < typed && typed < high);
        options.set(id.index(), 100);
        assert_eq!(options.value(id), 100, "a typed cap is kept");
        assert_eq!(options.offset_value(id.index(), 1), 120);
        assert_eq!(options.offset_value(id.index(), -1), 60);
    }

    #[test]
    fn typed_numbers_are_limited_and_moved_to_the_nearest_step() {
        for (id, text, expected) in [
            (SettingId::RenderDistance, "37", Some(37)),
            (SettingId::RenderDistance, "1", Some(5)),
            (SettingId::RenderDistance, "9999", Some(255)),
            (SettingId::MaxFramerate, "100", Some(100)),
            (SettingId::MaxFramerate, "0", Some(MIN_FIXED_FRAME_RATE)),
            (SettingId::MaxFramerate, "999", Some(MAX_FIXED_FRAME_RATE)),
            (SettingId::EntityDistance, "73", Some(75)),
            (SettingId::FullDetailDistance, "1", Some(16)),
            (SettingId::FullDetailDistance, "41", Some(48)),
            (SettingId::ChatFontSize, "124", Some(12)),
            (SettingId::ChatFontSize, "126", Some(13)),
            (SettingId::GuiScale, "0", Some(1)),
            (SettingId::GuiScale, "150", Some(150)),
            (SettingId::Gamma, "", None),
            (SettingId::Gamma, " ", None),
        ] {
            assert_eq!(typed_value(id, text), expected, "{id:?}: {text:?}");
        }
    }

    /// Opening a readout and leaving it unchanged must not change the setting.
    #[test]
    fn every_stop_survives_a_round_trip_through_its_text() {
        let options = SettingsOptions::default();
        for id in sliders() {
            let [_, most] = typed_range(id);
            assert!(most.to_string().len() < MAX_TYPED_BYTES, "{id:?}");
            for value in options.slider_stops(id) {
                let text = typed_text(id, value);
                if !text.is_empty() && id != SettingId::GuiScale {
                    assert_eq!(typed_value(id, &text), Some(value), "{id:?}");
                }
            }
        }
        assert_eq!(
            typed_text(SettingId::MaxFramerate, FRAME_RATE_UNLIMITED),
            ""
        );
        assert_eq!(typed_text(SettingId::FullDetailDistance, 0), "");
    }

    #[test]
    fn readouts_show_units() {
        let word = |key: &str| match key {
            "options.renderDistanceFormat" => "%s chunks".to_owned(),
            "options.percent.format" => "%s%%".to_owned(),
            key => key.to_owned(),
        };
        for (id, value, expected) in [
            (SettingId::RenderDistance, 16, "16 chunks"),
            (SettingId::MaxFramerate, 144, "144 FPS"),
            (SettingId::FieldOfView, 90, "90°"),
            (SettingId::Gamma, 50, "50%"),
            (SettingId::ChatFontSize, 12, "120%"),
            (SettingId::FullDetailDistance, 0, "Auto"),
            (SettingId::FullDetailDistance, 32, "32 chunks"),
            (SettingId::Msaa, 1, "Off"),
            (SettingId::Msaa, 4, "4x"),
        ] {
            assert_eq!(slider_label(id, value, false, &word), expected);
        }
        assert_eq!(french(FRAME_RATE_FORMAT), Some("%s IPS"));
    }
}

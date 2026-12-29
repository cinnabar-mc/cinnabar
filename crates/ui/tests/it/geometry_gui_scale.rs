use ui::{
    DesktopGuiScale, DpiScale, GeometryError, GuiScaleModifier, GuiScalePercent, UiScale, gui_scale,
};

#[test]
fn desktop_defaults_and_legacy_percentages_match_common_physical_windows() {
    for (physical, optimal, choices) in [
        ([1280, 720], 2, vec![(-1, 50), (0, 100)]),
        ([1366, 768], 3, vec![(-1, 67), (0, 100)]),
        ([1920, 1080], 4, vec![(-2, 50), (-1, 75), (0, 100)]),
        ([2560, 1440], 5, vec![(-2, 60), (-1, 80), (0, 100)]),
    ] {
        let desktop = DesktopGuiScale::for_window(physical);
        assert_eq!(gui_scale(physical, None), optimal, "{physical:?}");
        assert_eq!(gui_scale(physical, Some(0)), optimal, "{physical:?}");
        assert_eq!(desktop.scale_for_offset(0), optimal as u8, "{physical:?}");
        assert_eq!(
            desktop
                .offsets()
                .map(|offset| (
                    offset,
                    desktop
                        .percent(GuiScaleModifier::LegacyOffset(offset))
                        .get()
                ))
                .collect::<Vec<_>>(),
            choices,
            "{physical:?}"
        );
    }
}

#[test]
fn desktop_modifier_choices_match_viewport_thresholds() {
    for (physical, optimal, offsets) in [
        ([375, 249], 1, vec![0]),
        ([752, 500], 2, vec![-1, 0]),
        ([1128, 750], 3, vec![-1, 0]),
        ([1504, 1000], 4, vec![-2, -1, 0]),
        ([3840, 2160], 8, vec![-4, -3, -2, -1, 0]),
    ] {
        let desktop = DesktopGuiScale::for_window(physical);
        assert_eq!(gui_scale(physical, None), optimal);
        assert_eq!(desktop.offsets().collect::<Vec<_>>(), offsets);
        assert_eq!(desktop.scale_for_offset(0), optimal as u8);
        assert_eq!(desktop.scale_for_offset(i8::MAX), optimal as u8);
        assert_eq!(desktop.scale_for_offset(i8::MIN), optimal.div_ceil(2) as u8);
    }
}

#[test]
fn desktop_modifier_is_relative_to_the_current_optimal_scale() {
    assert_eq!(
        DesktopGuiScale::for_window([1920, 1080]).scale_for_offset(-1),
        3
    );
    assert_eq!(
        DesktopGuiScale::for_window([1280, 720]).scale_for_offset(-1),
        1
    );
    assert_eq!(
        DesktopGuiScale::for_window([1920, 1080]).scale_for_offset(-2),
        2
    );
    assert_eq!(
        DesktopGuiScale::for_window([1280, 720]).scale_for_offset(-2),
        1
    );
    assert_eq!(
        DesktopGuiScale::for_window([1366, 768]).scale_for_offset(-2),
        2
    );
    assert_eq!(
        DesktopGuiScale::for_window([2560, 1440]).scale_for_offset(-2),
        3
    );
}

#[test]
fn every_percentage_round_trips_on_the_slider_and_yields_a_valid_display_and_login_scale() {
    for optimal in 1..=8 {
        let desktop = DesktopGuiScale::for_window([376 * optimal, 250 * optimal]);
        for value in GuiScalePercent::MIN..=GuiScalePercent::MAX {
            let percent = GuiScalePercent::new(value).unwrap();
            assert_eq!(GuiScalePercent::from_fraction(percent.fraction()), percent);
            let modifier = GuiScaleModifier::Percent(percent);
            assert_eq!(desktop.percent(modifier), percent);
            assert!(desktop.offsets().contains(&desktop.login_offset(modifier)));
            let scale = desktop.scale(modifier);
            assert_eq!(scale, optimal as f32 * f32::from(value) / 100.0);
            for dpi in [DpiScale::MIN, 1.0, 1.5, 2.0, 3.0, DpiScale::MAX] {
                let scale = scale / (ui::FONT_DESIGN_PIXEL_TEXELS as f32 * dpi);
                assert!(scale.is_finite() && scale > 0.0);
                let display = UiScale::display_clamped(scale).unwrap().quantized();
                assert!((UiScale::DISPLAY_MIN..=UiScale::DISPLAY_MAX).contains(&display.get()));
            }
        }
    }
}

#[test]
fn slider_steps_saturate_and_display_clamping_rejects_non_finite_scales() {
    assert_eq!(GuiScalePercent::DEFAULT.step(i32::MIN).get(), 1);
    assert_eq!(GuiScalePercent::DEFAULT.step(i32::MAX).get(), 200);
    assert_eq!(GuiScalePercent::from_fraction(-1.0).get(), 1);
    assert_eq!(GuiScalePercent::from_fraction(2.0).get(), 200);
    for invalid in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
        assert_eq!(
            UiScale::display_clamped(invalid),
            Err(GeometryError::NonFinite)
        );
    }
    for (input, bound) in [(0.0, UiScale::DISPLAY_MIN), (100.0, UiScale::DISPLAY_MAX)] {
        assert!(UiScale::new_display(input).is_err());
        assert_eq!(UiScale::display_clamped(input).unwrap().get(), bound);
    }
}

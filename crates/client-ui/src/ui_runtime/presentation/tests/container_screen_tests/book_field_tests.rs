use super::*;

/// A writable book's page draws its caret where typing goes and follows caret keys; a selection
/// across its lines draws highlighted on each line instead.
#[test]
fn writable_book_page_draws_its_caret_and_selection_at_the_edit_point() {
    use super::super::super::forms::pack_harness::{drawn_texts, font};
    use semantic_input::KeyboardKey;

    let Some(mut presentation) = engine_presentation_with(font()) else {
        eprintln!(
            "skipping writable_book_page_draws_its_caret_and_selection_at_the_edit_point: missing local UI carrier; make assets"
        );
        return;
    };
    let mut player = player_state::PlayerState::new(1);
    let mut runtime = book(&mut player, false);
    runtime
        .screen_state_mut()
        .book
        .as_mut()
        .expect("the book is open")
        .pages[0] = "Quill\nInk".to_owned();
    let dpi = DpiScale::new(1.0).unwrap();
    let mut drawn = |runtime: &UiRuntime, now: u64| {
        presentation
            .build(&player, runtime, now, [1280, 720], dpi)
            .unwrap();
        let nodes = &presentation
            .publication
            .last_frame
            .as_ref()
            .expect("a frame")
            .nodes;
        let highlights = nodes
            .iter()
            .filter(|node| matches!(node.visual(), ui::UiVisual::InvertedSprite { .. }))
            .count();
        let caret = super::caret_offset(nodes, "QuillInk");
        (drawn_texts(nodes), highlights, caret)
    };
    let caret = json_ui::CARET_GLYPH;
    // The first frame finds the page's edit box, which the next one draws focused.
    drawn(&runtime, 500);
    let state = runtime.screen_state_mut();
    assert!(state.edit_text_key(KeyboardKey::Home, false, false, None));
    let (_, unselected, at_start) = drawn(&runtime, 1_000);
    assert_eq!(at_start, Some([0.0, 0.0]));
    assert!(
        runtime
            .screen_state_mut()
            .edit_text_key(KeyboardKey::End, false, false, None)
    );
    let (_, _, at_end) = drawn(&runtime, 2_000);
    let [across, down] = at_end.expect("a caret after the last line");
    assert!(across > 0.0 && down > 0.0, "{at_end:?}");
    assert!(runtime.screen_state_mut().select_all_text());
    let (texts, highlights, _) = drawn(&runtime, 3_000);
    assert!(texts.iter().any(|text| text == "QuillInk"), "{texts:?}");
    assert!(!texts.iter().any(|text| text.contains(caret)), "{texts:?}");
    assert_eq!(
        highlights,
        unselected + 2,
        "one highlight per selected line"
    );
}

/// Arrow keys follow the lines the page wrapped its text into, so a caret never leaves a line in
/// the middle of an Arabic run.
#[test]
fn a_book_caret_reads_wrapped_mixed_text_line_by_line() {
    use super::super::super::forms::pack_harness::font;
    use semantic_input::KeyboardKey;

    let Some(mut presentation) = engine_presentation_with(font()) else {
        eprintln!(
            "skipping a_book_caret_reads_wrapped_mixed_text_line_by_line: missing local UI carrier; make assets"
        );
        return;
    };
    let mut player = player_state::PlayerState::new(1);
    let mut runtime = book(&mut player, false);
    let page = format!("Quill {}", "اب تا ".repeat(16));
    runtime
        .screen_state_mut()
        .book
        .as_mut()
        .expect("the book is open")
        .pages[0] = page.clone();
    let dpi = DpiScale::new(1.0).unwrap();
    for now in [0, 1] {
        presentation
            .build(&player, &runtime, now, [1280, 720], dpi)
            .unwrap();
    }
    let layout = presentation
        .container_edit_layout()
        .expect("the page's painted layout");
    assert!(layout.lays_out(&page) && layout.line_count() > 2);
    let carets = layout.carets(&page);
    let state = runtime.screen_state_mut();
    state.edit_text_key(KeyboardKey::Home, false, false, None);
    let mut place = (0, 0);
    let mut steps = 0;
    loop {
        let before = state.field_caret().expect("a focused page").byte;
        state.edit_text_key(KeyboardKey::ArrowRight, false, false, Some(layout));
        let after = state.field_caret().expect("a focused page").byte;
        if after == before {
            break;
        }
        let stop = carets.stop(after);
        assert!(
            (stop.line, stop.x_64) > place,
            "{after}: {stop:?} after {place:?}"
        );
        place = (stop.line, stop.x_64);
        steps += 1;
    }
    assert!(steps > 64, "{steps}");
}

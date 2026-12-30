use super::*;

/// Preferences that equip `ids` from the top slot on.
fn preferences<const N: usize>(ids: [Option<&str>; N]) -> [Option<String>; EMOTE_SLOT_COUNT] {
    let mut ids = ids.into_iter();
    std::array::from_fn(|_| ids.next().flatten().map(str::to_owned))
}

/// The place of `emote` on the picker's open page.
fn choice(state: &EmoteState, emote: Item) -> usize {
    let choices = state.picker().unwrap().choices;
    choices
        .iter()
        .position(|value| *value == Some(emote))
        .unwrap()
}

#[test]
fn the_picker_lists_owned_catalog_clips_and_equips_the_chosen_entry() {
    let _catalog = cosmetics::test_support::catalog_lock();
    let free = cosmetics::test_support::emote("fixture:wheel", "Wheel fixture", true);
    let paid = cosmetics::test_support::emote("fixture:unowned", "Unowned fixture", false);
    cosmetics::emotes::activate(&[free, paid]);
    let mut state = EmoteState::default();
    state.apply_preferences(Some(&preferences([None])));
    state.open();
    state.change_emotes();
    let choices = state.picker().unwrap().choices;
    assert!(choices.contains(&Some(free)));
    assert!(!choices.contains(&Some(paid)));
    state.press(EmoteHit::Slot(7), 0);
    state.press(EmoteHit::Choice(choice(&state, free)), 0);
    assert!(state.is_picking(), "the picker stays open for more changes");
    let saved = state.take_preferences().unwrap();
    assert_eq!(saved[7].as_deref(), Some(free.id()));
    state.press(EmoteHit::Close, 0);
    assert!(state.is_open() && !state.is_picking());
    assert_eq!(state.activate_slot(7, 250), Some(free));
    assert_eq!(state.playback().unwrap().elapsed(750), 0.5);
}

#[test]
fn selecting_equipped_slot_starts_loop_without_changing_other_slots() {
    let _catalog = cosmetics::test_support::playback_catalog();
    let mut state = EmoteState::default();
    state.open();
    let emote = state.activate_slot(0, 125).unwrap();
    assert!(!state.is_open());
    let playback = state.playback().unwrap();
    assert_eq!(playback.emote, emote);
    assert_eq!(playback.elapsed(1_125), 1.0);
    assert_eq!(playback.elapsed(0), 0.0);
    assert!(emote.looping());
    assert!(state.take_preferences().is_none());
    state.stop();
    assert!(state.playback().is_none());
}

#[test]
fn choosing_an_equipped_emote_moves_it_and_choosing_it_again_empties_the_slot() {
    let _catalog = cosmetics::test_support::catalog_lock();
    let clips = ["fixture:first", "fixture:second"]
        .map(|id| cosmetics::test_support::emote(id, "Clip", true));
    cosmetics::emotes::activate(&clips);
    let mut state = EmoteState::default();
    state.open();
    state.change_emotes();
    assert_eq!(state.selected_slot(), Some(2), "the first empty slot");
    state.activate_slot(1, 100);
    state.choose(choice(&state, clips[0]));
    assert_eq!(state.slots()[..2], [Some(clips[1]), Some(clips[0])]);
    assert!(state.playback().is_none());
    let saved = state.take_preferences().unwrap();
    let mut restored = EmoteState::default();
    restored.apply_preferences(Some(&saved));
    assert_eq!(restored.slots(), state.slots());
    assert!(state.take_preferences().is_none());
    state.choose(choice(&state, clips[0]));
    assert_eq!(state.slots()[..2], [Some(clips[1]), None]);
    assert_eq!(state.take_preferences().unwrap()[1], None);
}

#[test]
fn preferences_reject_missing_catalog_entries_and_duplicate_pieces() {
    let _catalog = cosmetics::test_support::playback_catalog();
    let id = cosmetics::test_support::playback_emote().id().to_owned();
    let saved = preferences([Some(&id), Some("missing:fixture"), Some(&id)]);
    let mut state = EmoteState::default();
    state.apply_preferences(Some(&saved));
    assert!(state.slots()[0].is_some());
    assert!(state.slots()[1..].iter().all(Option::is_none));
    state.apply_preferences(Some(&std::array::from_fn(|_| None)));
    state.open();
    assert!(state.activate_slot(0, 0).is_none());
    assert!(
        state.is_open(),
        "empty wheel slots do not play a fabricated emote"
    );
}

#[test]
fn navigation_cancel_and_session_reset_preserve_equipped_preferences() {
    let _catalog = cosmetics::test_support::playback_catalog();
    let mut state = EmoteState::default();
    for (action, slot) in [([0, -1], 0), ([1, 0], 1), ([0, 1], 2), ([-1, 0], 3)] {
        state.open();
        state.handle_action(UiAction::Navigate(action), 0);
        assert_eq!(
            state.selected_slot(),
            Some(slot),
            "one step from the centre"
        );
    }
    for (action, slot) in [
        ([0, -1], 7),
        ([0, -1], 7),
        ([1, 0], 0),
        ([0, 1], 2),
        ([1, 0], 5),
        ([0, -1], 1),
        ([-1, 0], 3),
    ] {
        state.handle_action(UiAction::Navigate(action), 0);
        assert_eq!(state.selected_slot(), Some(slot));
    }
    state.change_emotes();
    state.handle_action(UiAction::Cancel, 0);
    assert!(state.is_open());
    assert!(!state.is_picking());
    state.handle_action(UiAction::Cancel, 0);
    assert!(!state.is_open());
    state.open();
    state.activate_slot(0, 0);
    let slots = *state.slots();
    state.reset();
    assert!(state.playback().is_none());
    assert!(!state.is_open());
    assert_eq!(state.slots(), &slots);
}

#[test]
fn restarting_at_the_same_clock_value_has_a_new_broadcast_identity() {
    let _catalog = cosmetics::test_support::playback_catalog();
    let mut state = EmoteState::default();
    state.open();
    state.activate_slot(0, 100);
    let first = state.playback().unwrap();
    state.stop();
    state.open();
    state.activate_slot(0, 100);
    let second = state.playback().unwrap();
    assert_eq!(first.start_millis, second.start_millis);
    assert_ne!(first.revision, second.revision);
}

#[test]
fn picker_pages_cover_owned_clips_and_retire_removed_choices_and_playback() {
    let _catalog = cosmetics::test_support::catalog_lock();
    let clips: Vec<_> = (0..PICKER_PAGE_SIZE + 2)
        .map(|index| {
            cosmetics::test_support::emote(&format!("fixture:page_{index}"), "Page fixture", true)
        })
        .collect();
    cosmetics::emotes::activate(&clips);
    let mut state = EmoteState::default();
    state.open();
    state.activate_slot(3, 0);
    assert!(state.playback().is_some());
    state.open();
    state.change_emotes();
    let mut listed = Vec::new();
    assert_eq!(state.picker().unwrap().page_count, 2);
    for _ in 0..2 {
        listed.extend(state.picker().unwrap().choices.into_iter().flatten());
        state.press(EmoteHit::NextPage, 0);
    }
    assert_eq!(listed, clips);
    state.press(EmoteHit::PreviousPage, 0);
    assert_eq!(state.picker().unwrap().page, 1);
    cosmetics::emotes::activate(&[]);
    state.apply_preferences(None);
    assert!(state.playback().is_none());
    let picker = state.picker().unwrap();
    assert_eq!((picker.page, picker.page_count), (0, 1));
    assert!(picker.choices.iter().all(Option::is_none));
    state.choose(0);
    assert!(state.take_preferences().is_none());
}

#[test]
fn directions_reach_every_choice_and_page_and_accept_equips_the_highlighted_one() {
    let _catalog = cosmetics::test_support::catalog_lock();
    let clips: Vec<_> = (0..PICKER_PAGE_SIZE + 2)
        .map(|index| {
            cosmetics::test_support::emote(&format!("fixture:focus_{index}"), "Focus", true)
        })
        .collect();
    cosmetics::emotes::activate(&clips);
    let mut state = EmoteState::default();
    state.apply_preferences(Some(&preferences([None])));
    state.open();
    state.change_emotes();
    state.handle_action(UiAction::Accept, 0);
    assert!(state.take_preferences().is_none(), "nothing is highlighted");
    for (step, page, focused) in [
        ([1, 0], 0, 0),
        ([0, -1], 0, 0),
        ([1, 0], 0, 1),
        ([0, 1], 0, 4),
        ([1, 0], 0, 5),
        ([1, 0], 1, 1),
        ([0, 1], 1, 1),
        ([1, 0], 0, 0),
        ([-1, 0], 1, 1),
    ] {
        state.handle_action(UiAction::Navigate(step), 0);
        let picker = state.picker().unwrap();
        assert_eq!(
            (picker.page, picker.focused),
            (page, Some(focused)),
            "{step:?}"
        );
    }
    state.cycle_slot(1);
    state.handle_action(UiAction::Accept, 0);
    assert_eq!(state.slots()[4], Some(clips[PICKER_PAGE_SIZE + 1]));
    state.cycle_slot(-2);
    assert_eq!(
        state.selected_slot(),
        Some(7),
        "slots cycle around the wheel"
    );
}

#[test]
fn down_reaches_a_shorter_row_and_stays_put_below_the_last_one() {
    let _catalog = cosmetics::test_support::catalog_lock();
    let clips: Vec<_> = (0..PICKER_PAGE_SIZE + 5)
        .map(|index| cosmetics::test_support::emote(&format!("fixture:down_{index}"), "Down", true))
        .collect();
    cosmetics::emotes::activate(&clips);
    let mut state = EmoteState::default();
    state.open();
    state.change_emotes();
    for (page, from, to) in [
        (0, 5, 8),
        (0, 6, 6),
        (1, 1, 4),
        (1, 2, 4),
        (1, 3, 3),
        (1, 4, 4),
    ] {
        while state.picker().unwrap().page != page {
            state.turn_page(1);
        }
        state.hover(Some(EmoteHit::Choice(from)));
        state.handle_action(UiAction::Navigate([0, 1]), 0);
        let focused = state.picker().unwrap().focused;
        assert_eq!(focused, Some(to), "from {from} on page {page}");
    }
}

/// Hovering an emote on the way to another slot must not change which slot is being filled.
#[test]
fn hovering_highlights_choices_without_moving_the_pickers_slot() {
    let _catalog = cosmetics::test_support::playback_catalog();
    let mut state = EmoteState::default();
    state.open();
    state.hover(Some(EmoteHit::Slot(6)));
    assert_eq!(state.selected_slot(), Some(6));
    state.change_emotes();
    state.hover(Some(EmoteHit::Slot(2)));
    assert_eq!(state.selected_slot(), Some(6));
    state.hover(Some(EmoteHit::Choice(0)));
    assert_eq!(state.picker().unwrap().focused, Some(0));
    assert_eq!(state.previewed()[EMOTE_SLOT_COUNT], state.slots()[0]);
    state.change_emotes();
    assert!(state.is_open() && !state.is_picking());
    assert_eq!(state.previewed()[EMOTE_SLOT_COUNT], None);
}

#[test]
fn fresh_defaults_follow_the_owned_catalog_and_refresh_without_fabricating_emotes() {
    let _catalog = cosmetics::test_support::catalog_lock();
    cosmetics::emotes::activate(&[]);
    let mut state = EmoteState::default();
    assert!(state.slots().iter().all(Option::is_none));
    let free = cosmetics::test_support::playback_emote();
    let paid = cosmetics::test_support::emote("fixture:default_unowned", "Unowned", false);
    cosmetics::emotes::activate(&[paid, free]);
    state.apply_preferences(None);
    assert_eq!(state.slots()[0], Some(free));
    assert!(state.slots()[1..].iter().all(Option::is_none));
    assert_eq!(EmoteState::default().slots(), state.slots());
    state.open();
    state.activate_slot(0, 0);
    cosmetics::emotes::activate(&[]);
    state.apply_preferences(None);
    assert!(state.slots().iter().all(Option::is_none));
    assert!(state.playback().is_none());
    state.open();
    state.change_emotes();
    assert!(state.previewed().iter().all(Option::is_none));
}

#[test]
fn a_four_slot_wheel_never_reaches_the_slots_it_hides() {
    let _catalog = cosmetics::test_support::catalog_lock();
    let clips: Vec<_> = (0..EMOTE_SLOT_COUNT)
        .map(|index| {
            cosmetics::test_support::emote(&format!("fixture:wheel_{index}"), "Clip", true)
        })
        .collect();
    cosmetics::emotes::activate(&clips);
    let mut state = EmoteState::default();
    state.open();
    state.hover(Some(EmoteHit::Slot(6)));
    state.set_wheel_layout([WheelLayout::Slices(4); 2]);
    assert_eq!(state.selected_slot(), None);
    let clockwise = [([0, -1], 0), ([1, 0], 1), ([0, 1], 2), ([-1, 0], 3)];
    let straight_across = [([1, 0], 1), ([0, -1], 0), ([0, 1], 2), ([-1, 0], 3)];
    for (step, slot) in clockwise.into_iter().chain(straight_across) {
        state.handle_action(UiAction::Navigate(step), 0);
        assert_eq!(state.selected_slot(), Some(slot));
    }
    assert_eq!(state.activate_slot(4, 0), None);
    assert!(state.is_open() && state.playback().is_none());
    state.change_emotes();
    assert_eq!(state.selected_slot(), Some(3));
    state.cycle_slot(1);
    assert_eq!(state.selected_slot(), Some(0));
    state.set_wheel_layout([WheelLayout::Tiles; 2]);
    state.open();
    assert_eq!(state.activate_slot(4, 0), Some(clips[4]));
}

#[test]
fn a_slot_highlighted_on_a_larger_wheel_is_not_filled_in_the_smaller_picker() {
    let _catalog = cosmetics::test_support::playback_catalog();
    let mut state = EmoteState::default();
    state.apply_preferences(Some(&preferences([None])));
    state.set_wheel_layout([WheelLayout::Slices(8), WheelLayout::Slices(4)]);
    state.open();
    state.hover(Some(EmoteHit::Slot(7)));
    assert_eq!(state.selected_slot(), Some(7));
    state.change_emotes();
    assert_eq!(state.selected_slot(), Some(0), "the first empty slot");
    state.press(EmoteHit::Slot(7), 0);
    state.press(EmoteHit::Choice(0), 0);
    assert!(state.slots()[0].is_some());
    assert!(state.slots()[1..].iter().all(Option::is_none));
}

#[test]
fn choosing_a_hidden_slots_emote_moves_it_without_filling_the_hidden_slot() {
    let _catalog = cosmetics::test_support::catalog_lock();
    let clips = ["a", "b", "c", "d", "e"]
        .map(|id| cosmetics::test_support::emote(&format!("fixture:hidden_{id}"), "Clip", true));
    cosmetics::emotes::activate(&clips);
    let mut state = EmoteState::default();
    state.set_wheel_layout([WheelLayout::Tiles, WheelLayout::Slices(4)]);
    state.open();
    state.change_emotes();
    state.press(EmoteHit::Slot(0), 0);
    state.press(EmoteHit::Choice(choice(&state, clips[4])), 0);
    let expected = preferences([4, 1, 2, 3].map(|index: usize| Some(clips[index].id())));
    assert_eq!(state.take_preferences(), Some(expected));
    state.press(EmoteHit::Choice(choice(&state, clips[3])), 0);
    let swapped = preferences([3, 1, 2, 4].map(|index: usize| Some(clips[index].id())));
    assert_eq!(state.take_preferences(), Some(swapped), "shown slots swap");
}

#[test]
fn directions_reach_every_slice_of_a_server_packs_wheel() {
    for count in 1..=EMOTE_SLOT_COUNT {
        let wheel = WheelLayout::Slices(count);
        let mut reached = std::collections::BTreeSet::from([next_slot(wheel, None, [0, -1])]);
        for _ in 0..count {
            for from in reached.clone() {
                let steps = [[0, -1], [1, 0], [0, 1], [-1, 0]];
                reached.extend(steps.map(|step| next_slot(wheel, Some(from), step)));
            }
        }
        assert!(reached.into_iter().eq(0..count), "{count} slices");
    }
}

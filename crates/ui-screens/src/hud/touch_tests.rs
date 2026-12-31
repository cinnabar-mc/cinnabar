//! Buttons and toggles a pack adds to the HUD answer touches through their own button mappings.

use json_ui::HudSlot;
use serde_json::{Value, json};
use ui::{DpiScale, SafeArea, TextLayoutCache};
use ui_engine::{test_support::fixture_font, text_metrics::TextMetrics};

use super::*;

/// A pack's HUD of `controls` and its last painted frame.
struct Hud {
    engine: FormEngine,
    screens: HudScreens,
    hits: Arc<[HitRegion]>,
}

impl Hud {
    /// `controls` may use `slot_prototype`, shaped like the hotbar's own button, and `pack_button`,
    /// a restyled one whose bindings replace the prototype's.
    fn new(controls: &Value) -> Self {
        let state = |text: &str| json!({"type":"label", "text":text, "size":["default",12]});
        let hud = json!({"namespace":"hud",
            "hud_screen":{"type":"screen", "controls":controls},
            "slot_prototype":{"type":"button", "size":[20,20],
                "$hotbar_select|default":"button.hotbar_select",
                "button_mappings":[{"from_button_id":"button.menu_select",
                    "to_button_id":"$hotbar_select", "mapping_type":"pressed",
                    "button_up_right_of_first_refusal":true}],
                "bindings":[{"binding_type":"collection_details",
                    "binding_collection_name":"hotbar_items"}]},
            "pack_button@hud.slot_prototype":{"prevent_touch_input":true,
                "default_control":"default", "hover_control":"hover", "pressed_control":"pressed",
                "controls":[{"default":state("up")}, {"hover":state("over")},
                    {"pressed":state("down")}],
                "bindings":[{"binding_name":"#hud_visible", "binding_name_override":"#visible",
                    "binding_type":"global"}]}
        });
        let mut hud = Self {
            engine: crisp_tests::engine_with_screens(
                &hud.to_string(),
                r#"{"namespace":"hud_crosshair","hud_crosshair_screen":{"type":"screen"}}"#,
            ),
            screens: HudScreens::default(),
            hits: Arc::from([]),
        };
        hud.paint();
        hud
    }

    /// Paints a frame and returns the label texts it shows.
    fn paint(&mut self) -> Vec<String> {
        let model = HudModel {
            hotbar: vec![HudSlot::default(); 9],
            ..Default::default()
        };
        let context = Context::desktop();
        let data = self.screens.begin(
            Some((&model, HudChanges::default(), 100)),
            &BTreeMap::new(),
            1,
            self.engine.catalog(),
        );
        let mut layouts = TextLayoutCache::new(32, 1024 * 1024);
        let mut frame = PaintFrame {
            layouts: &mut layouts,
            font: &fixture_font(),
            metrics: TextMetrics::for_viewport([1280, 720], DpiScale::new(1.0).unwrap(), Some(2)),
            solid_page: 0,
            safe_area: SafeArea::ZERO,
            content: [1280.0, 720.0],
            translate: &|_| None,
            language: [0; 3],
            now: 0.1,
            nodes: &mut Vec::new(),
            next: &mut 1,
            renderers: &mut [],
        };
        let drawn = self
            .screens
            .paint(
                &self.engine,
                HudInput {
                    crosshair: false,
                    renderers_unchanged: true,
                    catalog: self.engine.catalog(),
                    context: &context,
                    data,
                    paint: &HudPaint::default(),
                    icons: &[],
                },
                &mut frame,
            )
            .unwrap()
            .unwrap();
        self.hits = drawn.hits;
        self.screens
            .hud
            .nodes()
            .iter()
            .filter_map(|node| match &node.draw {
                json_ui::Draw::Text { text, .. } if !text.is_empty() => Some(text.clone()),
                _ => None,
            })
            .collect()
    }

    fn hit(&self, name: &str) -> &HitRegion {
        self.hits
            .iter()
            .find(|hit| hit.name == name)
            .unwrap_or_else(|| panic!("{name} takes input"))
    }

    /// One step of `finger` at the centre of the control named `name`. Whether the HUD changed.
    fn touch(&mut self, name: &str, finger: u64, phase: HudTouchPhase) -> bool {
        self.interact(name, finger, phase).changed
    }

    /// Delivers a touch at a control's centre and returns its dispatched events.
    fn interact(&mut self, name: &str, finger: u64, phase: HudTouchPhase) -> HudTouched {
        self.interact_at(name, finger, phase, 0.)
    }

    /// Sends a timed touch for mappings and sounds that depend on earlier taps.
    fn interact_at(
        &mut self,
        name: &str,
        finger: u64,
        phase: HudTouchPhase,
        now: f64,
    ) -> HudTouched {
        let rect = self.hit(name).rect;
        let contact = HudContact {
            point: [rect.x + rect.w / 2.0, rect.y + rect.h / 2.0],
            finger,
            phase,
            now,
        };
        self.screens.touch(&self.hits, contact)
    }

    /// Hotbar actions the HUD reports for one release.
    fn release(&mut self, name: &str, now: f64) -> Vec<HudAction> {
        self.interact_at(name, 1, HudTouchPhase::Up, now)
            .events
            .iter()
            .filter_map(|event| match event {
                json_ui::ScreenEvent::Button(button) => HudAction::on_release(button),
                _ => None,
            })
            .collect()
    }

    fn touch_at(&mut self, point: [f64; 2], finger: u64, phase: HudTouchPhase) -> HudTouched {
        let contact = HudContact {
            finger,
            phase,
            point,
            now: 0.0,
        };
        self.screens.touch(&self.hits, contact)
    }
}

#[test]
fn a_global_mapping_with_the_same_target_as_a_slot_is_not_a_slot_press() {
    let mut hud = Hud::new(&json!([
        {"switch":{"type":"toggle", "size":[20,20], "toggle_name":"switch",
            "button_mappings":[{"from_button_id":"button.menu_select",
                "to_button_id":"button.menu_select", "mapping_type":"pressed"}]}},
        {"seven":{"type":"button", "size":[20,20], "offset":[40,0], "button_mappings":[
            {"from_button_id":"button.menu_select", "to_button_id":"button.slot_7",
                "mapping_type":"pressed"},
            {"from_button_id":"button.menu_select", "to_button_id":"button.slot_7",
                "mapping_type":"global", "consume_event":false}
        ]}}
    ]));
    hud.touch("switch", 1, HudTouchPhase::Down);
    assert_eq!(hud.release("switch", 0.1), []);
    hud.touch("seven", 1, HudTouchPhase::Down);
    assert_eq!(hud.release("seven", 0.1), [HudAction::SelectSlot(6)]);
}

#[test]
fn a_slot_ignoring_input_scope_does_not_take_a_toggle_tap() {
    let mut hud = Hud::new(&json!([
        {"switch":{"type":"toggle", "size":[20,20], "toggle_name":"switch",
            "button_mappings":[{"from_button_id":"button.menu_select",
                "to_button_id":"button.menu_select", "mapping_type":"pressed"}]}},
        {"seven":{"type":"button", "size":[20,20], "offset":[40,0], "button_mappings":[
            {"from_button_id":"button.menu_select", "to_button_id":"button.slot_7",
                "mapping_type":"pressed", "ignore_input_scope":true}
        ]}}
    ]));
    hud.touch("switch", 1, HudTouchPhase::Down);
    let tap = hud.interact("switch", 1, HudTouchPhase::Up);
    assert!(!tap.events.iter().any(|event| matches!(event,
        json_ui::ScreenEvent::Button(button) if HudAction::on_release(button).is_some()
    )));
    assert!(
        tap.events
            .iter()
            .any(|event| matches!(event, json_ui::ScreenEvent::Toggle { checked: true, .. }))
    );
    hud.touch("seven", 1, HudTouchPhase::Down);
    assert_eq!(hud.release("seven", 0.1), [HudAction::SelectSlot(6)]);
}

#[test]
fn a_direct_slot_press_works_after_a_global_mapping() {
    let mut hud = Hud::new(&json!([
        {"seven":{"type":"button", "size":[20,20], "button_mappings":[
            {"from_button_id":"button.menu_select", "to_button_id":"button.slot_8",
                "mapping_type":"global", "consume_event":false},
            {"from_button_id":"button.menu_select", "to_button_id":"button.slot_7",
                "mapping_type":"pressed", "button_up_right_of_first_refusal":true}
        ]}},
        {"away":{"type":"input_panel", "size":[20,20], "offset":[40,0], "prevent_touch_input":true}}
    ]));
    for release in ["seven", "away"] {
        hud.touch("seven", 1, HudTouchPhase::Down);
        assert_eq!(hud.release(release, 0.1), [HudAction::SelectSlot(6)]);
    }
}

#[test]
fn a_touch_double_press_completes_the_second_cycle_on_release() {
    let mut hud = Hud::new(&json!([
        {"next":{"type":"button", "size":[20,20], "button_mappings":[
            {"from_button_id":"button.menu_select", "to_button_id":"button.hotbar_inventory_right",
                "mapping_type":"pressed"},
            {"from_button_id":"button.menu_select", "to_button_id":"button.hotbar_inventory_right",
                "mapping_type":"double_pressed", "input_mode_condition":"not_gamepad"}
        ]}}
    ]));
    for now in [0., 0.2] {
        hud.interact_at("next", 1, HudTouchPhase::Down, now);
        assert_eq!(hud.release("next", now + 0.05), [HudAction::NextSlot]);
    }
}

#[test]
fn a_hover_only_panel_leaves_the_slot_under_it_pressable() {
    let mut hud = Hud::new(&json!([
        {"seven@hud.pack_button":{"$hotbar_select":"button.slot_7"}},
        {"cover":{"type":"input_panel", "size":[20,20], "layer":5, "consume_hover_events":true}}
    ]));
    hud.touch("seven", 1, HudTouchPhase::Down);
    hud.touch("seven", 1, HudTouchPhase::Move);
    let held = hud.paint();
    assert_eq!(hud.release("seven", 0.1), [HudAction::SelectSlot(6)]);
    assert_eq!(held, ["down"]);
}

#[test]
fn a_held_slot_keeps_the_toggle_sound_cooldown() {
    let mut hud = Hud::new(&json!([
        {"seven@hud.pack_button":{"$hotbar_select":"button.slot_7"}},
        {"switch":{"type":"toggle", "size":[20,20], "offset":[40,0], "toggle_name":"switch",
            "sounds":[{"event_type":"button_event", "sound_name":"click",
                "min_seconds_between_plays":1.0}],
            "button_mappings":[{"from_button_id":"button.menu_select",
                "to_button_id":"button.menu_select", "mapping_type":"pressed"}]}}
    ]));
    let tap = |hud: &mut Hud, now| {
        hud.interact_at("switch", 2, HudTouchPhase::Down, now);
        let result = hud.interact_at("switch", 2, HudTouchPhase::Up, now);
        assert!(
            result
                .events
                .iter()
                .any(|event| matches!(event, json_ui::ScreenEvent::Toggle { .. }))
        );
        result.events.iter().any(|event| {
            matches!(event,
            json_ui::ScreenEvent::Sound { name, .. } if name == "click")
        })
    };
    assert!(tap(&mut hud, 0.));
    hud.interact_at("seven", 1, HudTouchPhase::Down, 0.1);
    assert!(!tap(&mut hud, 0.2));
    assert_eq!(hud.release("seven", 0.3), [HudAction::SelectSlot(6)]);
    assert!(tap(&mut hud, 1.1));
}

#[test]
fn a_gamepad_double_press_leaves_both_touch_cycle_taps_intact() {
    let mut hud = Hud::new(&json!([
        {"next":{"type":"button", "size":[20,20], "button_mappings":[
            {"from_button_id":"button.menu_select", "to_button_id":"button.slot_1",
                "mapping_type":"double_pressed", "input_mode_condition":"gamepad"},
            {"from_button_id":"button.menu_select", "to_button_id":"button.hotbar_inventory_right",
                "mapping_type":"pressed"}
        ]}}
    ]));
    for now in [0., 0.2] {
        hud.interact_at("next", 1, HudTouchPhase::Down, now);
        assert_eq!(hud.release("next", now + 0.05), [HudAction::NextSlot]);
    }
}

#[test]
fn a_pack_button_shows_its_pressed_control_only_while_pressed() {
    let mut hud = Hud::new(&json!([
        {"seven@hud.pack_button":{"$hotbar_select":"button.slot_7"}},
        {"eight@hud.pack_button":{"$hotbar_select":"button.slot_8", "offset":[40,0]}}
    ]));
    let [off, away] = [[1.0, 1.0], [500.0, 300.0]];
    assert_eq!(hud.paint(), ["up", "up"]);
    assert!(!hud.touch_at(off, 1, HudTouchPhase::Down).changed);
    assert!(hud.touch("seven", 1, HudTouchPhase::Down));
    assert_eq!(hud.paint(), ["down", "up"]);
    // The newest press keeps the highlight when the older finger lifts.
    assert!(hud.touch("eight", 2, HudTouchPhase::Down));
    assert_eq!(hud.paint(), ["up", "down"]);
    assert!(!hud.touch("seven", 1, HudTouchPhase::Up));
    assert!(hud.touch("eight", 2, HudTouchPhase::Up));
    assert_eq!(hud.paint(), ["up", "up"]);

    hud.touch("seven", 1, HudTouchPhase::Down);
    assert!(hud.touch_at(away, 1, HudTouchPhase::Move).changed);
    assert_eq!(hud.paint(), ["up", "up"]);

    hud.touch("seven", 1, HudTouchPhase::Down);
    assert!(hud.screens.cancel_touch());
    assert!(!hud.screens.cancel_touch());
    assert_eq!(hud.paint(), ["up", "up"]);
}

#[test]
fn tapping_a_toggle_with_another_finger_preserves_the_held_slot_release() {
    let mut hud = Hud::new(&json!([
        {"seven@hud.pack_button":{"$hotbar_select":"button.slot_7"}},
        {"switch":{"type":"toggle", "size":[20,20], "offset":[40,0], "toggle_name":"switch",
            "button_mappings":[{"from_button_id":"button.menu_select",
                "to_button_id":"button.menu_select", "mapping_type":"pressed"}]}}
    ]));
    hud.touch("seven", 1, HudTouchPhase::Down);
    hud.touch("switch", 2, HudTouchPhase::Down);
    let toggle = hud.interact("switch", 2, HudTouchPhase::Up);
    assert!(
        toggle
            .events
            .iter()
            .any(|event| matches!(event, json_ui::ScreenEvent::Toggle { .. }))
    );
    hud.paint();
    let release = hud.interact("seven", 1, HudTouchPhase::Up);
    assert!(release.events.iter().any(|event| matches!(event,
        json_ui::ScreenEvent::Button(button) if button.interacted && button.id == "button.slot_7"
    )));

    // Cancelling the displaced finger or losing gameplay focus discards its press.
    for lose_focus in [false, true] {
        hud.touch("seven", 1, HudTouchPhase::Down);
        hud.touch("switch", 2, HudTouchPhase::Down);
        if lose_focus {
            hud.screens.cancel_touch();
        } else {
            hud.touch("seven", 1, HudTouchPhase::Cancel);
            hud.touch("switch", 2, HudTouchPhase::Up);
        }
        assert!(
            hud.interact("seven", 1, HudTouchPhase::Up)
                .events
                .is_empty()
        );
    }
}

#[test]
fn hud_buttons_name_their_action_through_their_mapping() {
    let cases = [
        ("button.slot_1", Some(HudAction::SelectSlot(0))),
        ("button.slot_9", Some(HudAction::SelectSlot(8))),
        ("button.slot_0", None),
        (
            "button.hotbar_inventory_left",
            Some(HudAction::PreviousSlot),
        ),
        ("button.hotbar_inventory_right", Some(HudAction::NextSlot)),
        (
            "button.hotbar_inventory_button",
            Some(HudAction::OpenInventory),
        ),
        ("button.menu_exit", None),
    ];
    for (button, action) in cases {
        let hud = Hud::new(&json!([{"probe@hud.pack_button":{"$hotbar_select":button}}]));
        assert_eq!(HudAction::of(hud.hit("probe")), action, "{button}");
    }
}

/// `button.hotbar_select` reads the index its `collection_details` binding publishes; a pack that
/// replaces the prototype's bindings leaves it without one.
#[test]
fn hotbar_select_takes_its_slot_from_collection_details() {
    let hud = Hud::new(&json!([{"cells":{"type":"collection_panel", "size":[60,20],
    "collection_name":"hotbar_items", "controls":[
        {"bound@hud.slot_prototype":{"collection_index":4}},
        {"unbound@hud.pack_button":{"collection_index":4}}
    ]}}]));
    assert_eq!(
        HudAction::of(hud.hit("bound")),
        Some(HudAction::SelectSlot(4))
    );
    assert_eq!(HudAction::of(hud.hit("unbound")), None);
}

#[test]
fn a_hud_toggle_shows_what_a_pack_binds_to_it() {
    let mut hud = Hud::new(&json!([
        {"switch":{"type":"toggle", "size":[20,20], "toggle_name":"switch",
            "prevent_touch_input":true,
            "button_mappings":[{"from_button_id":"button.menu_select",
                "to_button_id":"button.menu_select", "mapping_type":"pressed"}]}},
        {"extra":{"type":"label", "text":"extra", "size":["default",12], "bindings":[
            {"binding_type":"view", "source_control_name":"switch",
                "source_property_name":"#toggle_state", "target_property_name":"#visible"}]}}
    ]));
    let hidden: [&str; 0] = [];
    assert_eq!(hud.paint(), hidden);
    for shown in [&["extra"][..], &hidden, &["extra"]] {
        hud.touch("switch", 1, HudTouchPhase::Down);
        hud.touch("switch", 1, HudTouchPhase::Up);
        assert_eq!(hud.paint(), shown);
    }
    // A cancelled press flips nothing, and a new session starts the toggle over.
    hud.touch("switch", 1, HudTouchPhase::Down);
    hud.touch("switch", 1, HudTouchPhase::Cancel);
    assert_eq!(hud.paint(), ["extra"]);
    hud.screens.restart_bindings();
    assert_eq!(hud.paint(), hidden);
}

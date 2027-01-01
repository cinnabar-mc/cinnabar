//! Native artwork follows its renderer. Composite elements follow their layout control.

use json_ui::{
    Draw, DrawNode,
    vanilla::{Control, Renderer},
};
use std::sync::{Arc, Weak};
use ui::mod_hud::VanillaElement::{
    self, Actionbar, AirBubbles, Armor, BossBars, Chat, Experience, Health, Hotbar, MountHealth,
    PaperDoll, SelectedItemName, Title,
};

/// Classifications share the lifetime of the emitted layout, including animated relayouts.
/// A weak identity prevents address reuse without keeping any old draw nodes alive.
#[derive(Default)]
pub struct ElementMap {
    layout: Option<Weak<[DrawNode]>>,
    kinds: Vec<Option<VanillaElement>>,
}

impl ElementMap {
    /// Classifies a new layout once, in the order the painter visits its nodes.
    pub fn refresh(
        &mut self,
        nodes: &Arc<[DrawNode]>,
        classify: fn(&DrawNode) -> Option<VanillaElement>,
    ) {
        if self
            .layout
            .as_ref()
            .is_some_and(|old| std::ptr::eq(old.as_ptr(), Arc::as_ptr(nodes)))
        {
            return;
        }
        self.kinds.clear();
        self.kinds.extend(nodes.iter().map(classify));
        self.layout = Some(Arc::downgrade(nodes));
    }

    /// The element containing a draw in this layout, if any.
    pub fn get(&self, position: usize) -> Option<VanillaElement> {
        self.kinds.get(position).copied().flatten()
    }
}

/// Identifies one element without mistaking a sibling or another factory instance for it.
pub(super) fn element(node: &DrawNode) -> Option<VanillaElement> {
    const NATIVE: &[(Renderer, VanillaElement)] = &[
        (Renderer::HeartRenderer, Health),
        (Renderer::ArmorRenderer, Armor),
        (Renderer::BubblesRenderer, AirBubbles),
        (Renderer::HorseHeartRenderer, MountHealth),
        (Renderer::PaperDollRenderer, PaperDoll),
        (Renderer::HudPlayerRenderer, PaperDoll),
        (Renderer::LivePlayerRenderer, PaperDoll),
        (Renderer::HotbarSlotsRenderer, Hotbar),
        (Renderer::HotbarRenderer, Hotbar),
        (Renderer::HotbarCooldownRenderer, Hotbar),
    ];
    if let Draw::Custom { renderer, .. } = &node.draw
        && let Some((_, kind)) = NATIVE.iter().find(|(name, _)| name.as_str() == renderer)
    {
        return Some(*kind);
    }
    const HOTBAR: &str = Control::HotbarPanel.as_str();
    const ITEM: &str = Control::ItemNameText.as_str();
    const TITLE: &str = Control::HudTitleText.as_str();
    const ACTIONBAR: &str = Control::HudActionbarText.as_str();
    // Chat rows live under the chat panel's item factory; its world-text padding siblings are
    // not chat, so only the row subtree names classify.
    const CHAT: &[&str] = &[
        "chat_panel",
        "chat_item",
        "chat_grid_item",
        "chat_background",
        "chat_text",
        "chat_label",
    ];
    // The native bar and level share a container with the hotbar. Classify the
    // artwork itself, including the level beside a locator bar, before its parent.
    let mut parts = node
        .key
        .split('/')
        .map(|part| part.split(['[', '~']).next().unwrap_or_default());
    // Boss bars and other widgets reuse these names. Only search below an XP root.
    let mut experience = parts.clone();
    if experience.any(|part| matches!(part, "exp_rend" | "exp_rend_resizable" | "java_exp_bar"))
        && experience.any(|part| {
            matches!(
                part,
                "empty_progress_bar"
                    | "full_progress_bar"
                    | "progress_bar_nub"
                    | "progress_text_label"
            )
        })
    {
        return Some(Experience);
    }
    parts.find_map(|part| match part {
        "java_exp_bar" | "java_level" => Some(Experience),
        HOTBAR | "java_offhand" => Some(Hotbar),
        ITEM => Some(SelectedItemName),
        "boss_health_panel" => Some(BossBars),
        TITLE => Some(Title),
        ACTIONBAR => Some(Actionbar),
        part if CHAT.contains(&part) => Some(Chat),
        _ => None,
    })
}

#[test]
fn named_elements_classify_once_per_layout_even_when_node_count_stays_fixed() {
    let mut map = ElementMap::default();
    let mut label = crate::test_support::history_node("42", 20.);
    label.key = "hud/java_level/label".into();
    let first = Arc::from([label.clone()]);
    map.refresh(&first, element);
    assert_eq!(map.get(0), Some(Experience));
    map.refresh(&Arc::clone(&first), |_| {
        panic!("reclassified retained layout")
    });
    label.key = "hud/hotbar_panel/label".into();
    map.refresh(&Arc::from([label]), element);
    assert_eq!(map.get(0), Some(Hotbar));
}

#[test]
fn named_elements_separate_native_experience_from_hotbar_and_locator_art() {
    let mut label = crate::test_support::history_node("42", 20.);
    for parent in ["hotbar_panel/exp_rend", "exp_rend_resizable"] {
        for child in [
            "empty_progress_bar",
            "full_progress_bar",
            "progress_bar_nub",
            "progress_text_label",
        ] {
            label.key = format!("hud/{parent}/resizing_xp_bar_with_hotbar/{child}[0]/draw");
            assert_eq!(element(&label), Some(Experience), "{child}");
        }
    }
    label.key = "hud/exp_rend_resizable/resizing_locator_bar/progress_text_label".into();
    assert_eq!(element(&label), Some(Experience));
    label.key = "hud/exp_rend_resizable/resizing_locator_bar/locator_bar".into();
    assert_eq!(element(&label), None);
    label.key = "hud/hotbar_panel/exp_rend/resizing_xp_bar_with_hotbar/slot".into();
    assert_eq!(element(&label), Some(Hotbar));
}

#[test]
fn chat_rows_classify_under_their_panel_names_only() {
    let mut label = crate::test_support::history_node("42", 20.);
    for key in [
        "hud/java_chat_overlay/cinnabar_chat/chat_panel/chat_item[0]/chat_background/chat_text[0]/draw",
        "hud/java_chat_overlay/cinnabar_top_chat/chat_panel/chat_item[2]/chat_background/draw",
        "hud/chat_panel/chat_grid_item/chat_background/chat_text/draw",
    ] {
        label.key = key.into();
        assert_eq!(element(&label), Some(Chat), "{key}");
    }
    // World-text padding shares the top chat's stack without being chat.
    for key in [
        "hud/java_chat_overlay/cinnabar_top_chat/world_text_padding/position_padding/player_position/draw",
        "hud/root_panel/chat_stack/number_of_days_played/draw",
    ] {
        label.key = key.into();
        assert_eq!(element(&label), None, "{key}");
    }
}

#[test]
fn named_elements_keep_shared_progress_art_with_its_owner() {
    let mut label = crate::test_support::history_node("42", 20.);
    for (parent, expected) in [
        (
            "boss_health_panel[0]/progress_bar_for_collections",
            Some(BossBars),
        ),
        ("hotbar_panel", Some(Hotbar)),
        ("unrelated", None),
        ("hotbar_panel/exp_rend_resizable~1", Some(Experience)),
    ] {
        label.key = format!("hud/{parent}/empty_progress_bar/draw");
        assert_eq!(element(&label), expected, "{parent}");
    }
}

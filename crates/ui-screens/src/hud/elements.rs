//! Native artwork follows its renderer. Composite elements follow their layout control.

use json_ui::{
    Draw, DrawNode,
    vanilla::{Control, Renderer},
};
use ui::mod_hud::VanillaElement::{self, *};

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
    node.key
        .split('/')
        .find_map(|part| match part.split(['[', '~']).next()? {
            "java_exp_bar" | "java_level" => Some(Experience),
            HOTBAR | "java_offhand" => Some(Hotbar),
            ITEM => Some(SelectedItemName),
            "boss_health_panel" => Some(BossBars),
            TITLE => Some(Title),
            ACTIONBAR => Some(Actionbar),
            _ => None,
        })
}

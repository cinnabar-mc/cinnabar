//! The bindings a container cell answers for the stack it shows.

use std::sync::Arc;

use json_ui::{CollectionItem, DataSource, HitRegion, Scalar};
use protocol::NetworkItemStack;
use serde_json::Value;
use ui::IconRef;

/// A stack's hover text as retail 1.26.70 binds it: `§o` for a custom name, a colour code, the
/// name and `§r`, then each lore line after `\n§5§o`, then `§r§r`. Server packs read lore out of
/// this text and slice it by byte offset, so the codes count.
pub(crate) fn hover_text(
    names: &std::collections::HashMap<(i32, u32), Arc<str>>,
    stack: &NetworkItemStack,
) -> String {
    let custom = protocol::item_custom_name(&stack.extra_data);
    let italic = if custom.is_some() { "§o" } else { "" };
    let name = custom.or_else(|| names.get(&(stack.network_id, stack.metadata)).cloned());
    let display = protocol::item_display(&stack.extra_data);
    if name.is_none() && display.lore.is_empty() {
        return String::new();
    }
    let color = if protocol::item_has_enchantment_list(&stack.extra_data) {
        "§b"
    } else {
        "§f"
    };
    let mut text = format!("{italic}{color}{}§r", name.as_deref().unwrap_or_default());
    for line in display.lore.iter() {
        // A label lays out no more than this, so later lines could never show.
        if text.len() >= ui::UiLimits::MAX_LAYOUT_TEXT_BYTES {
            break;
        }
        text.push_str("\n§5§o");
        text.push_str(line);
    }
    text.push_str("§r§r");
    text
}

/// The hover text the cell under `region` binds, empty when it binds none. Recipe book rows name
/// theirs apart from the other cells.
pub(super) fn bound_hover_text(data: &DataSource, region: &HitRegion) -> String {
    use json_ui::vanilla::Binding;
    [Binding::HoverText, Binding::RecipeHoverText]
        .into_iter()
        .find_map(|name| match data.region_value(region, name.as_str())? {
            Scalar::Text(text) => Some(text.clone()),
            _ => None,
        })
        .unwrap_or_default()
}

/// Builds collections with one icon-table entry per cell, keeping later bindings stable.
pub(super) struct Cells<'a> {
    pub(super) names: &'a std::collections::HashMap<(i32, u32), Arc<str>>,
    pub(super) facts: &'a inventory::SessionItemFacts,
    pub(super) icons: &'a mut Vec<IconRef>,
}

impl Cells<'_> {
    /// Empty cells reserve their index so later slots keep the same bindings.
    pub(super) fn reserve_icon(&mut self, icon: Option<IconRef>) {
        self.icons.push(icon.unwrap_or(IconRef {
            color_mask: None,
            page: 0,
            uv: [0; 4],
            glint: false,
        }));
    }

    pub(super) fn cell(
        &mut self,
        stack: Option<&NetworkItemStack>,
        icon: Option<IconRef>,
        durability: Option<f32>,
    ) -> CollectionItem {
        let index = self.icons.len();
        self.reserve_icon(icon);
        let mut item =
            CollectionItem::default().with("#item_renderer_data", Scalar::Json(Value::Null));
        if stack.is_some() && icon.is_some() {
            item = item.with("#item_renderer_data", Scalar::Num(index as f64));
        }
        // Older packs show their item renderer through this.
        item = item.with(
            "#show_item",
            Scalar::Bool(stack.is_some() && icon.is_some()),
        );
        let count = stack.map_or(0, |stack| stack.count);
        let hover = stack.map_or_else(String::new, |stack| hover_text(self.names, stack));
        item.with(
            "#inventory_stack_count",
            Scalar::Text(if count > 1 {
                count.to_string()
            } else {
                String::new()
            }),
        )
        .with("#hover_text", Scalar::Text(hover))
        .with(
            "#item_id_aux",
            Scalar::Int(i64::from(
                stack.map_or(-1, |stack| self.facts.id_aux(stack)),
            )),
        )
        .with("#is_selected_slot", Scalar::Bool(false))
        // The classic cell art; the controller always answers the background.
        .with("#container_item_background", Scalar::Int(0))
        .with("#container_item_modifier", Scalar::Int(0))
        .with(
            "#item_durability_visible",
            Scalar::Bool(durability.is_some()),
        )
        .with("#item_durability_total_amount", Scalar::Num(1000.0))
        .with(
            "#item_durability_current_amount",
            Scalar::Num(f64::from(durability.unwrap_or(1.0)) * 1000.0),
        )
    }
}

/// A recipe-book ghost: the missing item on the red cell art.
pub(super) fn ghost_cell(item: CollectionItem) -> CollectionItem {
    item.with(
        "#container_item_background",
        Scalar::Int(GHOST_CELL_BACKGROUND),
    )
}

/// `#container_item_background` for a cell the selected recipe still needs.
const GHOST_CELL_BACKGROUND: i64 = 3;

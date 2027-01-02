//! Item icons for `inventory_item_renderer` controls, supplied by each screen's controller.

use std::{cell::OnceCell, collections::BTreeMap};

use json_ui::{CollectionItem, DataSource};
use serde_json::Value;

use ui::IconRef;

use super::{
    Canvas,
    screen::{CustomDraw, CustomRenderer, PaintError},
};

/// Draws `inventory_item_renderer` controls from a screen's item icons.
#[derive(Default)]
pub struct ItemRenderer<'a> {
    /// Icons `#item_renderer_data` indexes.
    icons: &'a [IconRef],
    /// Icons an `#item_id_aux` names, by that value.
    id_aux: &'a [(i64, IconRef)],
    /// The screen's rows, for controls naming an item by key alone, as packs from before
    /// `#item_renderer_data` do: a row with that key lends its icon.
    rows: Option<&'a DataSource>,
    /// `rows` by key, gathered when a control first asks.
    keyed: OnceCell<BTreeMap<i64, usize>>,
}

impl<'a> ItemRenderer<'a> {
    pub fn new(
        icons: &'a [IconRef],
        id_aux: &'a [(i64, IconRef)],
        rows: Option<&'a DataSource>,
    ) -> Self {
        Self {
            icons,
            id_aux,
            rows,
            keyed: OnceCell::new(),
        }
    }

    /// The icon of the row holding `key`.
    fn row_icon(&self, key: i64) -> Option<IconRef> {
        let keyed = self.keyed.get_or_init(|| {
            let number = |item: &CollectionItem, name: &str| item.values.get(name)?.as_number();
            self.rows
                .into_iter()
                .flat_map(DataSource::items)
                .filter_map(|item| {
                    let icon = index(number(item, "#item_renderer_data")?, self.icons.len())?;
                    Some((number(item, "#item_id_aux")? as i64, icon))
                })
                .collect()
        });
        self.icons.get(*keyed.get(&key)?).copied()
    }
}

impl CustomRenderer for ItemRenderer<'_> {
    fn paint(
        &mut self,
        node: &CustomDraw<'_>,
        canvas: &mut Canvas<'_>,
    ) -> Result<bool, PaintError> {
        paint_icon(node, canvas, || {
            icon(node.data, self.icons, self.id_aux)
                .copied()
                .or_else(|| self.row_icon(unanswered_key(node.data)?))
        })
    }
}

/// Draws pack-authored item keys through the screen's admitted item registry and artwork.
pub struct ItemIdAuxRenderer<'a> {
    pub icon: &'a dyn Fn(i32, u32) -> Option<IconRef>,
}

impl CustomRenderer for ItemIdAuxRenderer<'_> {
    fn paint(
        &mut self,
        node: &CustomDraw<'_>,
        canvas: &mut Canvas<'_>,
    ) -> Result<bool, PaintError> {
        paint_icon(node, canvas, || {
            let (id, aux) = item_id_aux(node.data)?;
            (self.icon)(id, aux)
        })
    }
}

/// Paints valid artwork for the inventory renderer, leaving other controls to their owner.
fn paint_icon(
    node: &CustomDraw<'_>,
    canvas: &mut Canvas<'_>,
    icon: impl FnOnce() -> Option<IconRef>,
) -> Result<bool, PaintError> {
    if node.renderer != "inventory_item_renderer" {
        return Ok(false);
    }
    if let Some(icon) = icon().filter(|icon| icon.uv[0] < icon.uv[2] && icon.uv[1] < icon.uv[3]) {
        canvas.push(icon.visual(node.alpha([255; 4])), node.dest)?;
    }
    Ok(true)
}

/// Decodes the signed item ID and auxiliary value of a numeric pack key; invalid keys stay empty.
fn item_id_aux(data: &BTreeMap<String, Value>) -> Option<(i32, u32)> {
    if data.contains_key("#item_renderer_data") {
        return None;
    }
    let value = data.get("#item_id_aux")?.as_f64()?;
    if !value.is_finite()
        || value.fract() != 0.0
        || value < i32::MIN as f64
        || value > u32::MAX as f64
    {
        return None;
    }
    let packed = value as i64 as u32;
    (packed != u32::MAX).then_some(((packed as i32) >> 16, packed & 0x7fff))
}

/// The key of a control that binds no `#item_renderer_data`; an empty cell's names no item.
fn unanswered_key(data: &BTreeMap<String, Value>) -> Option<i64> {
    if data.contains_key("#item_renderer_data") {
        return None;
    }
    let key = data.get("#item_id_aux")?.as_f64()? as i64;
    (key != -1).then_some(key)
}

fn icon<'a>(
    data: &BTreeMap<String, Value>,
    icons: &'a [IconRef],
    id_aux: &'a [(i64, IconRef)],
) -> Option<&'a IconRef> {
    match data.get("#item_renderer_data") {
        // A present Null is our explicit Option::None, not an unanswered
        // binding. It must neither reuse an old index nor fall back to id_aux.
        Some(value) => icons.get(index(value.as_f64()?, icons.len())?),
        None => {
            let key = data.get("#item_id_aux")?.as_f64()? as i64;
            Some(&id_aux.iter().find(|(id, _)| *id == key)?.1)
        }
    }
    .filter(|icon| icon.uv[0] < icon.uv[2] && icon.uv[1] < icon.uv[3])
}

fn index(value: f64, len: usize) -> Option<usize> {
    if !value.is_finite() || value < 0.0 || value.fract() != 0.0 || value >= len as f64 {
        return None;
    }
    Some(value as usize)
}

#[cfg(test)]
mod tests;

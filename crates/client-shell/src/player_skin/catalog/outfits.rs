//! Named presets share the wardrobe worker and the active selection transaction.

use super::{DressingRoomView, InstallLayout, edits, read_bounded, save, write_selection};
use launcher::dressing_room::{MAX_OUTFITS, Outfit};
use std::{path::PathBuf, sync::Arc};

const MAX_BYTES: u64 = MAX_OUTFITS as u64 * 4096;

#[derive(Debug)]
pub(crate) enum Edit {
    Name(usize, String),
    Delete(usize),
    Apply(usize),
}

/// Resolves the local preset file beside the skin library, where older clients leave it intact.
fn path(layout: &InstallLayout) -> PathBuf {
    layout.skin_selection_file().with_file_name("outfits.json")
}

/// Reads bounded presets without requiring their content or grants to be available yet.
pub(super) fn load(layout: &InstallLayout) -> Arc<[Outfit]> {
    read_bounded(&path(layout), MAX_BYTES)
        .ok()
        .and_then(|bytes| serde_json::from_slice::<Vec<Outfit>>(&bytes).ok())
        .map(|mut outfits| {
            outfits.truncate(MAX_OUTFITS);
            outfits.into()
        })
        .unwrap_or_default()
}

/// Reuses the same validation for native and browser sessions, committing native changes atomically.
pub(crate) fn edit(
    layout: Option<&InstallLayout>,
    view: &mut DressingRoomView,
    edit: Edit,
) -> Result<(), String> {
    let apply = matches!(edit, Edit::Apply(_));
    let mut next = view.clone();
    match edit {
        Edit::Name(index, name) => name_outfit(&mut next, index, &name)?,
        Edit::Delete(index) => {
            let mut outfits = next.outfits.to_vec();
            if index >= outfits.len() {
                return Err("This outfit is no longer available.".into());
            }
            outfits.remove(index);
            next.outfits = outfits.into();
        }
        Edit::Apply(index) => apply_outfit(&mut next, index)?,
    }
    if let Some(layout) = layout {
        if apply {
            save(layout, &next)?;
        } else {
            let bytes = serde_json::to_vec_pretty(&next.outfits).map_err(|err| err.to_string())?;
            if bytes.len() as u64 > MAX_BYTES {
                return Err("Your saved outfits could not fit in the wardrobe.".into());
            }
            write_selection(layout, &path(layout), &bytes)?;
        }
    }
    *view = next;
    Ok(())
}

/// Renames the existing preset or captures the active look at the end of the list.
fn name_outfit(view: &mut DressingRoomView, index: usize, name: &str) -> Result<(), String> {
    let name = edits::valid_name(name)?;
    let mut outfits = view.outfits.to_vec();
    if outfits
        .iter()
        .enumerate()
        .any(|(at, outfit)| at != index && outfit.name.to_lowercase() == name.to_lowercase())
    {
        return Err("An outfit already has that name.".into());
    }
    if let Some(outfit) = outfits.get_mut(index) {
        outfit.name = name.to_owned();
    } else if index == outfits.len() && outfits.len() < MAX_OUTFITS {
        let skin = view.selected_skin().ok_or("Choose a skin before saving.")?;
        outfits.push(Outfit {
            name: name.to_owned(),
            skin: skin.id.clone(),
            cape: view.selected_cape().map(|cape| cape.id.clone()),
            cosmetics: cosmetics::resolve(&view.selected_cosmetics, cosmetics::owns)
                .into_iter()
                .map(|item| {
                    (
                        item.descriptor().equipment_slot().to_owned(),
                        Some(item.id().to_owned()),
                    )
                })
                .collect(),
        });
    } else {
        return Err("There is no room for another outfit.".into());
    }
    view.outfits = outfits.into();
    Ok(())
}

/// Validates the complete outfit before replacing the active selection.
fn apply_outfit(view: &mut DressingRoomView, index: usize) -> Result<(), String> {
    let outfit = view
        .outfits
        .get(index)
        .ok_or("This outfit is no longer available.")?;
    let skin = view
        .skins
        .iter()
        .position(|skin| skin.id == outfit.skin)
        .ok_or("This outfit's skin is unavailable.")?;
    let cape = outfit
        .cape
        .as_ref()
        .map(|id| {
            view.capes
                .iter()
                .position(|cape| &cape.id == id)
                .ok_or("This outfit's cape is unavailable.")
        })
        .transpose()?;
    let cosmetics = cosmetics::resolve(&outfit.cosmetics, cosmetics::owns);
    if cosmetics.len() != outfit.cosmetics.values().flatten().count() {
        return Err("A cosmetic in this outfit is unavailable or no longer owned.".into());
    }
    view.selected = Some(skin);
    view.selected_cape = cape;
    view.selected_cosmetics.clone_from(&outfit.cosmetics);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn presets_survive_reopening_and_apply_atomically_after_missing_items_return() {
        let layout = super::super::tests::layout();
        let fallback = crate::player_skin::LocalPlayerSkin::generated_default("outfit fixture");
        let mut view = super::super::load(&layout, &fallback);
        let wing = render_model::hats::fixture::dragon_wings();
        super::super::toggle_cosmetic(&mut view, Some(wing)).unwrap();
        edit(Some(&layout), &mut view, Edit::Name(0, "Flight".into())).unwrap();
        assert!(!layout.skin_selection_file().exists());
        let mut view = super::super::load(&layout, &fallback);
        assert_eq!(view.outfits[0].name, "Flight");
        let skins = std::mem::take(&mut view.skins);
        let before = view.clone();
        assert!(edit(Some(&layout), &mut view, Edit::Apply(0)).is_err());
        assert_eq!(view, before);
        view.skins = skins;
        edit(Some(&layout), &mut view, Edit::Apply(0)).unwrap();
        assert_eq!(
            cosmetics::resolve(&view.selected_cosmetics, cosmetics::owns),
            [wing]
        );
        assert_eq!(load(&layout), view.outfits);
    }
}

//! Original cosmetic wardrobe fixtures for the optional snapshot capture feature.

use super::{Arc, Fixture, MenuScreen, MenuView};

/// Wears an item as if the player had just chosen it.
fn equip(wardrobe: &mut launcher::dressing_room::DressingRoomView, item: cosmetics::Item) {
    wardrobe.selected_cosmetics.insert(
        item.descriptor().equipment_slot().to_owned(),
        Some(item.id().into()),
    );
    wardrobe.inspected_cosmetic = Some(item);
}

/// Shows an anonymous wardrobe with the first original cosmetic equipped.
pub(super) fn wardrobe() -> Fixture {
    let mut view = MenuView::new(true, "Player".into());
    view.screen = MenuScreen::DressingRoom;
    let item = render_model::hats::fixture::bunny();
    render_model::hats::fixture::crown();
    render_model::hats::fixture::devil_horns();
    render_model::hats::fixture::shoulder_parrot();
    render_model::hats::fixture::dragon_wings();
    let wardrobe = Arc::make_mut(&mut view.dressing_room);
    wardrobe.section = launcher::dressing_room::DressingRoomSection::Cosmetics;
    equip(wardrobe, item);
    Fixture::Menu(Box::new(view))
}

/// Shows free and unowned collections together, describing an unowned item.
pub(super) fn locked_cosmetics() -> Fixture {
    let mut fixture = wardrobe();
    let locked = render_model::hats::fixture::locked_bunny();
    if let Fixture::Menu(view) = &mut fixture {
        Arc::make_mut(&mut view.dressing_room).inspected_cosmetic = Some(locked);
    }
    fixture
}

/// Shows a filtered cosmetic gallery without changing the equipped character.
pub(super) fn cosmetic_category(category: launcher::dressing_room::CosmeticCategory) -> Fixture {
    let mut fixture = wardrobe();
    if let Fixture::Menu(view) = &mut fixture {
        Arc::make_mut(&mut view.dressing_room).cosmetic_category = category;
    }
    fixture
}

/// Shows the catalog gallery with the original devil horns selected.
pub(super) fn devil_horns() -> Fixture {
    let mut fixture = wardrobe();
    if let Fixture::Menu(view) = &mut fixture {
        equip(
            Arc::make_mut(&mut view.dressing_room),
            render_model::hats::fixture::devil_horns(),
        );
    }
    fixture
}

/// Shows independent head and back selections together in the compact catalog gallery.
pub(super) fn dragon_wings() -> Fixture {
    let mut fixture = devil_horns();
    if let Fixture::Menu(view) = &mut fixture {
        equip(
            Arc::make_mut(&mut view.dressing_room),
            render_model::hats::fixture::dragon_wings(),
        );
    }
    fixture
}

/// Shows the parrot alongside head and back items in the cosmetics gallery.
pub(super) fn parrot() -> Fixture {
    let mut fixture = dragon_wings();
    if let Fixture::Menu(view) = &mut fixture {
        let wardrobe = Arc::make_mut(&mut view.dressing_room);
        wardrobe.section = launcher::dressing_room::DressingRoomSection::Cosmetics;
        wardrobe.cosmetic_category = launcher::dressing_room::CosmeticCategory::Pet;
        equip(wardrobe, render_model::hats::fixture::shoulder_parrot());
    }
    fixture
}

/// Shows the saved looks view using an original wing and cloth fixture.
pub(super) fn outfits() -> Fixture {
    use launcher::dressing_room::{DressingRoomSection, Outfit};
    let mut fixture = dragon_wings();
    if let Fixture::Menu(view) = &mut fixture {
        let room = Arc::make_mut(&mut view.dressing_room);
        room.section = DressingRoomSection::Outfits;
        equip(room, render_model::hats::fixture::cloth());
        room.outfits = [Outfit {
            name: "Night flight".into(),
            skin: "fixture:skin".into(),
            cape: None,
            cosmetics: room.selected_cosmetics.clone(),
        }]
        .into();
        room.selected = Some(0);
    }
    fixture
}

/// Shows the shared look of a nearby fixture player.
pub(super) fn inspector() -> Fixture {
    use launcher::dressing_room::{DressingRoomSection, PlayerLook, PlayerLookKey};
    let mut fixture = wardrobe();
    if let Fixture::Menu(view) = &mut fixture {
        let room = Arc::make_mut(&mut view.dressing_room);
        room.section = DressingRoomSection::Inspector;
        let key = PlayerLookKey {
            session: 1,
            actor: 2,
            spawn: 3,
        };
        room.nearby_looks = [PlayerLook {
            key,
            name: "RiverBuilder".into(),
            cosmetics: [
                render_model::hats::fixture::cloth(),
                render_model::hats::fixture::dragon_wings(),
            ]
            .into(),
        }]
        .into();
        room.inspected_player = Some(key);
    }
    fixture
}

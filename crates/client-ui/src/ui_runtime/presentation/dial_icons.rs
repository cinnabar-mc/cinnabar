//! Animated dial icons: compasses and clocks show their strip frame for this frame.

use super::UiPresentationRuntime;

impl UiPresentationRuntime {
    /// The strip frames dial icons show.
    #[must_use]
    pub const fn dial_frames(&self) -> inventory::DialFrames {
        self.images.dial_frames
    }

    /// Replaces the strip frames dial icons show from now on.
    /// Whether the frames changed.
    pub fn set_dial_frames(&mut self, frames: inventory::DialFrames) -> bool {
        std::mem::replace(&mut self.images.dial_frames, frames) != frames
    }

    /// The strip frame dial item `identifier` shows, as an icon identity. A pack's own complete
    /// strip, carried by the session, animates in place of everything else, a still icon of the
    /// same pack included. Otherwise `None` for session overrides, other items, dials without a
    /// frame, or a catalog without their frames.
    #[must_use]
    pub fn dial_icon_key(&self, identifier: &str, metadata: u32) -> Option<(&'static str, u32)> {
        let strip = assets::icon::dial::dial_strip(identifier)?;
        if let Some(frame) = self.images.dial_frames.frame(strip.kind)
            && frame < self.session_dial_frames(strip)
        {
            return Some((strip.frames_identifier, frame));
        }
        if self.session_item_icon(identifier, metadata).is_some() {
            return None;
        }
        self.images
            .dial_frames
            .icon_key(identifier, self.images.icon_catalog.as_deref()?)
    }

    /// Returns all carried frames of the currently animated dial, respecting session overrides.
    #[must_use]
    pub fn dial_icon_frames(
        &self,
        identifier: &str,
        metadata: u32,
    ) -> Option<(&'static str, std::ops::Range<u32>)> {
        let (identifier, _) = self.dial_icon_key(identifier, metadata)?;
        let session = assets::icon::dial::DIAL_STRIPS
            .iter()
            .find(|strip| strip.frames_identifier == identifier)
            .map_or(0, |strip| self.session_dial_frames(strip));
        let count = if session > 0 {
            session
        } else {
            self.images.icon_catalog.as_deref()?.frame_count(identifier)
        };
        Some((identifier, 0..count))
    }

    /// The frames of `strip` the session carries: all of its native frames when a pack supplied
    /// the strip, else none, because a partial strip is never shown.
    fn session_dial_frames(&self, strip: &assets::icon::dial::DialStrip) -> u32 {
        let native = inventory::strip_frames(strip.kind);
        if self
            .images
            .session_icons
            .frame_count(strip.frames_identifier)
            >= native
        {
            native
        } else {
            0
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;
    use crate::test_support::fixture_hud;
    use crate::ui_runtime::UiRuntime;
    use crate::ui_runtime::presentation::publish::item_icons::test_support::stack_icon;
    use ui_engine::test_support::fixture_font;

    #[test]
    fn dial_frames_preserve_session_icons_and_restore_after_removal() {
        use super::super::session_icons::{SessionIcon, SessionIcons, observe};
        let mut presentation = presentation(inventory::COMPASS_FRAMES);
        presentation.set_dial_frames(inventory::DialFrames {
            compass: Some(7),
            recovery_compass: Some(7),
            clock: Some(7),
        });
        let original = icon(&presentation, "minecraft:compass");
        let identifiers = [
            "minecraft:compass",
            "minecraft:recovery_compass",
            "minecraft:clock",
        ];
        let overrides = Arc::new(SessionIcons {
            icons: identifiers
                .iter()
                .map(|identifier| SessionIcon {
                    identifier: (*identifier).into(),
                    metadata: 0,
                    width: 1,
                    height: 1,
                    rgba8: vec![255, 0, 0, 255].into(),
                })
                .collect(),
            ..Default::default()
        });
        observe(&mut presentation, Some(&overrides));
        for identifier in identifiers {
            assert_eq!(presentation.dial_icon_key(identifier, 0), None);
            assert_eq!(presentation.dial_icon_frames(identifier, 0), None);
            assert_eq!(
                icon(&presentation, identifier),
                presentation.item_icon(identifier, 0)
            );
        }
        assert_ne!(icon(&presentation, "minecraft:compass"), original);
        observe(&mut presentation, None);
        assert_eq!(icon(&presentation, "minecraft:compass"), original);
        assert_eq!(
            presentation.dial_icon_frames("minecraft:compass", 0),
            Some(("minecraft:compass_atlas", 0..inventory::COMPASS_FRAMES))
        );
    }

    /// A pack's strip frames, each a distinct flat colour, and optionally a still compass icon.
    fn pack_strip(frames: u32, still: bool) -> std::sync::Arc<super::super::SessionIcons> {
        use super::super::SessionIcon;
        let icon = |identifier: &str, metadata: u32, red: u8| SessionIcon {
            identifier: identifier.into(),
            metadata,
            width: 1,
            height: 1,
            rgba8: vec![red, 90, 90, 255].into(),
        };
        let mut icons: Vec<_> = (0..frames)
            .map(|frame| icon("minecraft:compass_atlas", frame, 100 + frame as u8))
            .collect();
        if still {
            icons.push(icon("minecraft:compass", 0, 250));
        }
        std::sync::Arc::new(super::super::SessionIcons {
            icons,
            ..Default::default()
        })
    }

    #[test]
    fn a_packs_strip_animates_in_place_of_the_still_and_carried_icons() {
        use super::super::session_icons::observe;
        let mut presentation = presentation(inventory::COMPASS_FRAMES);
        presentation.set_dial_frames(inventory::DialFrames {
            compass: Some(7),
            recovery_compass: None,
            clock: None,
        });
        // The pack ships its strip and, as packs do, a still compass of its own.
        observe(
            &mut presentation,
            Some(&pack_strip(inventory::COMPASS_FRAMES, true)),
        );
        assert_eq!(
            presentation.dial_icon_key("minecraft:compass", 0),
            Some(("minecraft:compass_atlas", 7))
        );
        assert_eq!(
            presentation.dial_icon_frames("minecraft:compass", 0),
            Some(("minecraft:compass_atlas", 0..inventory::COMPASS_FRAMES))
        );
        let shown = icon(&presentation, "minecraft:compass");
        assert_eq!(shown, presentation.item_icon("minecraft:compass_atlas", 7));
        assert_ne!(
            shown,
            presentation.startup_item_icon("minecraft:compass_atlas", 7),
            "the pack's frame, not the base game's"
        );
        presentation.set_dial_frames(inventory::DialFrames {
            compass: Some(8),
            recovery_compass: None,
            clock: None,
        });
        assert_ne!(icon(&presentation, "minecraft:compass"), shown);
    }

    #[test]
    fn an_incomplete_pack_strip_leaves_the_still_icon_in_charge() {
        use super::super::session_icons::observe;
        let mut presentation = presentation(inventory::COMPASS_FRAMES);
        presentation.set_dial_frames(inventory::DialFrames {
            compass: Some(7),
            recovery_compass: None,
            clock: None,
        });
        observe(&mut presentation, Some(&pack_strip(4, true)));
        assert_eq!(presentation.dial_icon_key("minecraft:compass", 0), None);
        assert_eq!(presentation.dial_icon_frames("minecraft:compass", 0), None);
    }

    /// A presentation whose catalog has a static compass and clock and `frames` compass strip
    /// frames, each its own sprite.
    fn presentation(frames: u32) -> UiPresentationRuntime {
        let mut entries = vec![
            assets::IconEntry {
                identifier: "minecraft:clock".into(),
                metadata: 0,
                sprite: 0,
            },
            assets::IconEntry {
                identifier: "minecraft:compass".into(),
                metadata: 0,
                sprite: 0,
            },
        ];
        entries.extend((0..frames).map(|frame| assets::IconEntry {
            identifier: "minecraft:compass_atlas".into(),
            metadata: frame,
            sprite: frame + 1,
        }));
        let sprites: Vec<_> = (0..=frames)
            .map(|sprite| assets::IconSprite {
                width: 1,
                height: 1,
                rgba8: vec![sprite as u8; 4].into(),
            })
            .collect();
        let icons = assets::RuntimeIconCatalog::decode(
            &assets::encode_icon_catalog([7; 32], &sprites, &entries).unwrap(),
        )
        .unwrap();
        UiPresentationRuntime::with_hud_and_icons(fixture_font(), fixture_hud(), Arc::new(icons))
            .unwrap()
    }

    /// The slot icon of a one-item stack of `identifier`.
    fn icon(presentation: &UiPresentationRuntime, identifier: &str) -> Option<ui::IconRef> {
        let stack = protocol::NetworkItemStack {
            network_id: 1,
            count: 1,
            ..protocol::NetworkItemStack::empty()
        };
        let item = client_world::CanonicalItemStack {
            trim: None,
            use_animation: assets::item_use::ItemUseAnimation::None,
            grip: assets::item::grip::ItemGrip::Unresolved,
            glint: assets::item::glint::ItemGlint::Unresolved,
            identity: assets::ItemStackIdentity::empty(),
            identifier: Some(identifier.into()),
            visual: assets::ItemVisualRoute::Missing,
            map_id: None,
            shield_pattern: None,
            charged_projectile: None,
            charged_projectile_role: assets::item_use::ItemProjectileRole::None,
            damage: None,
            durability: assets::item::durability::ItemDurability::NotDamageable,
            enchanted: false,
        };
        stack_icon(&UiRuntime::new(1), presentation, &stack, item, None)
    }

    #[test]
    fn compass_icons_show_their_frame_and_keep_the_static_icon_without_frames() {
        let mut presentation = presentation(inventory::COMPASS_FRAMES);
        let still = icon(&presentation, "minecraft:compass");
        assert_eq!(still, presentation.item_icon("minecraft:compass", 0));
        assert_eq!(presentation.dial_icon_frames("minecraft:compass", 0), None);
        presentation.set_dial_frames(inventory::DialFrames {
            compass: Some(7),
            recovery_compass: None,
            clock: Some(3),
        });
        assert_eq!(
            icon(&presentation, "minecraft:compass"),
            presentation.item_icon("minecraft:compass_atlas", 7)
        );
        assert_eq!(
            icon(&presentation, "minecraft:clock"),
            presentation.item_icon("minecraft:clock", 0),
            "no clock frames are carried"
        );
        assert_eq!(presentation.dial_icon_frames("minecraft:clock", 0), None);
    }

    /// Only a dial in a displayed slot invalidates the HUD, even as all needles advance.
    #[test]
    fn dial_publication_tracks_hotbar_offhand_and_open_inventory_icons() {
        use crate::ui_runtime::presentation::{
            FrameReuse, ItemIconFrames, PendingUiPublication, PreviewCapture,
            capture_hud_frame_if_changed, render_prepared_ui,
        };
        use protocol::{
            ContainerIdentity, InventoryContentEvent, InventoryEvent, NetworkItemStack,
            OFFHAND_WINDOW_ID, PLAYER_INVENTORY_WINDOW_ID,
        };
        use render_model::{UiPublication, UiRebuildCause};

        let mut stream = chunk_pipeline::WorldStream::new(protocol::WorldBootstrap {
            local_player_unique_id: 1,
            local_player_runtime_id: 1,
            dimension: 0,
            player_position: [0.0; 3],
            world_spawn_position: [0; 3],
            air_network_id: 0,
            block_network_ids_are_hashes: false,
        });
        let entries = protocol::vanilla_item_registry();
        let compass = entries
            .iter()
            .find(|entry| entry.identifier.as_ref() == "minecraft:compass")
            .unwrap()
            .network_id;
        assert!(stream.seed_item_registry(protocol::ItemRegistryEvent { entries }));
        for (window, slot, open, redraw) in [
            (PLAYER_INVENTORY_WINDOW_ID, 2, false, true),
            (OFFHAND_WINDOW_ID, 0, false, true),
            (PLAYER_INVENTORY_WINDOW_ID, 12, false, false),
            (PLAYER_INVENTORY_WINDOW_ID, 12, true, true),
        ] {
            let mut presentation = presentation(inventory::COMPASS_FRAMES);
            presentation.set_frame_reuse(FrameReuse::Skip);
            if open {
                presentation
                    .enable_json_ui_inline(crate::test_support::container_carrier())
                    .unwrap();
            }
            let mut runtime = UiRuntime::new(1);
            runtime.session.inventory_open = open;
            let mut player = player_state::PlayerState::new(1);
            let mut slots = vec![NetworkItemStack::empty(); slot + 1];
            slots[slot] = NetworkItemStack {
                network_id: compass,
                stack_network_id: 1,
                count: 1,
                ..NetworkItemStack::empty()
            };
            player
                .inventory
                .ledger_mut()
                .apply(&InventoryEvent::Content(InventoryContentEvent {
                    container: ContainerIdentity::window(window),
                    slots: slots.into(),
                    storage_item: Default::default(),
                }));
            // Publish twice per millisecond, then change the visible cell without advancing time.
            let hotbar =
                window == PLAYER_INVENTORY_WINDOW_ID && slot < protocol::HOTBAR_SLOT_COUNT as usize;
            let end = if hotbar { 101 } else { 2 };
            for step in 0..=end {
                let now_millis = 1_000 + step / 2;
                let frame = if step == end { 2 } else { 1 };
                let changed = step == 0 || (step == end && redraw);
                presentation.set_dial_frames(inventory::DialFrames {
                    compass: Some(frame),
                    clock: Some((step % 3) as u32),
                    recovery_compass: None,
                });
                let capture = capture_hud_frame_if_changed(
                    &player,
                    &mut runtime,
                    &mut presentation,
                    Some(stream.authority().inventory_ui()),
                    true,
                    now_millis,
                    ItemIconFrames::default(),
                    step != 0,
                );
                assert_eq!(
                    capture.presentation_changed, changed,
                    "window {window}, slot {slot}, open {open}, frame {frame}"
                );
                let prepared = PendingUiPublication {
                    inventory: runtime.capture_presentation_inventory(&player),
                    preview: PreviewCapture {
                        skin: None,
                        ready: false,
                        pose: Default::default(),
                        shown: false,
                        hands: false,
                    },
                    item_icons: capture.icons,
                    now_millis,
                    physical_size: [1280, 720],
                    dpi_scale: ui::DpiScale::new(1.0).unwrap(),
                };
                let causes = if capture.presentation_changed {
                    UiRebuildCause::Presentation.into()
                } else {
                    Default::default()
                };
                let published =
                    render_prepared_ui(&player, &mut runtime, &mut presentation, prepared, causes)
                        .unwrap();
                if changed {
                    assert!(published.is_some());
                    assert_eq!(
                        presentation.last_publication(),
                        Some(UiPublication::Built(causes))
                    );
                } else if hotbar {
                    assert!(published.is_none(), "unchanged compass at step {step}");
                    assert_eq!(
                        presentation.last_publication(),
                        Some(UiPublication::Repeated)
                    );
                }
                let expected = presentation
                    .item_icon("minecraft:compass_atlas", frame)
                    .unwrap();
                let hud = presentation.hud_frame();
                if window == OFFHAND_WINDOW_ID {
                    assert_eq!(hud.offhand_icon, Some(expected));
                    assert_eq!(capture.icons.1, Some(expected));
                } else {
                    assert_eq!(hud.inventory_icons.0[slot], Some(expected));
                    if slot < hud.hotbar_icons.len() {
                        assert_eq!(hud.hotbar_icons[slot], Some(expected));
                    }
                }
            }
        }
    }
}

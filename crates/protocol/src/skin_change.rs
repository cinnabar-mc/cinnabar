//! Client-authored classic appearance updates.

use render_api::{ABSENT_GEOMETRY_DATA, DEFAULT_SKIN_GEOMETRY_ENGINE_VERSION};

use bedrock_protocol_1_26_70::enums::{
    SkinAnimatedTextureType, SkinAnimationExpression, SkinArmSize,
};
use bedrock_protocol_1_26_70::packets::{self, PlayerSkin};
use bedrock_protocol_1_26_70::types::{SerializedSkin, SerializedSkinImage, SkinAnimatedImage};
use bedrock_protocol_1_26_70::wire;
use sha2::{Digest, Sha256};

/// The built-in classic skin pack used by custom wide and slim models.
const CLASSIC_SKIN_PACK_ID: &str = "c18e65aa-7b21-4637-9b63-8ad63622ef01";

/// The pack used for images imported by the player.
const CUSTOM_SKIN_PACK_ID: &str = "aaaaaaaa-7b21-4637-9b63-8ad63622ef01";

/// The trusted-skin flag a client-authored skin carries. The server decides trust itself, but the
/// flag must name a state: Bedrock Dedicated Server drops the connection when it is empty.
const UNTRUSTED_SKIN_FLAG: &str = "false";

/// Returns a built-in skin's pack identity without minting a per-login UUID.
pub fn builtin_skin_id(name: &str) -> String {
    format!("{CLASSIC_SKIN_PACK_ID}.{name}")
}

/// Returns an imported skin's pack identity: the custom pack plus a UUID, the same shape native
/// gives the files it imports. The UUID comes from the persisted image name, so an image keeps its
/// identity across joins, and a 64-digit digest name doesn't reach the 100-character limit some
/// servers enforce on skin IDs.
pub fn custom_skin_id(image_name: &str) -> String {
    let digest = Sha256::digest(image_name.as_bytes());
    let mut bytes = [0; 16];
    bytes.copy_from_slice(&digest[..16]);
    format!("{CUSTOM_SKIN_PACK_ID}.{}", uuid::Uuid::from_bytes(bytes))
}

/// Returns the classic model's skin-pack identity, independent of login and player UUIDs.
pub(crate) fn classic_skin_id(arm_size: &str) -> String {
    let name = if arm_size == "slim" {
        "CustomSlim"
    } else {
        "Custom"
    };
    builtin_skin_id(name)
}

/// Selects the classic model when no skin-authored resource patch is available.
pub(crate) fn classic_skin_resource_patch(arm_size: &str) -> String {
    let model = if arm_size == "slim" {
        "geometry.humanoid.customSlim"
    } else {
        "geometry.humanoid.custom"
    };
    serde_json::json!({"geometry":{"default":model}}).to_string()
}

pub fn cape_content_id(cape: &render_api::CapeImage) -> String {
    let mut hash = Sha256::new();
    hash.update(cape.width.to_le_bytes());
    hash.update(cape.height.to_le_bytes());
    hash.update(cape.rgba8.as_ref());
    format!("cape:{:x}", hash.finalize())
}

pub fn set_skin_packet_uuid(packet: &mut crate::Packet, uuid: [u8; 16]) {
    if let packets::Packet::PlayerSkin(skin) = &mut *packet.data {
        skin.uuid = uuid::Uuid::from_bytes(uuid);
    }
}

/// Retains the selected model version on a client-authored appearance update.
pub fn set_skin_packet_engine_version(packet: &mut crate::Packet, version: &str) {
    if let packets::Packet::PlayerSkin(skin) = &mut *packet.data {
        skin.serialized_skin.geometry_data_min_engine_version = version.into();
    }
}

/// Both login claims and appearance updates use the generated wire enums.
pub(crate) fn animation_types(
    image: &render_api::SkinAnimation,
) -> (SkinAnimatedTextureType, SkinAnimationExpression) {
    use render_api::SkinAnimationKind;
    let kind = match image.kind {
        SkinAnimationKind::Face => SkinAnimatedTextureType::Face,
        SkinAnimationKind::Body32 => SkinAnimatedTextureType::Body32x32,
        SkinAnimationKind::Body128 => SkinAnimatedTextureType::Body128x128,
    };
    let expression = if image.blinking {
        SkinAnimationExpression::Blinking
    } else {
        SkinAnimationExpression::Linear
    };
    (kind, expression)
}

/// Keeps all frames in one unmodified RGBA strip.
fn animated_image(image: &render_api::SkinAnimation) -> SkinAnimatedImage {
    let (animated_texture_type, animation_expression) = animation_types(image);
    SkinAnimatedImage {
        skin_image: SerializedSkinImage {
            width: wire::U32LE(image.width),
            height: wire::U32LE(image.height),
            image_bytes: image.rgba8.to_vec().into(),
        },
        frames: wire::F32LE(image.frames as f32),
        animated_texture_type,
        animation_expression,
    }
}

/// Sends the same pixels and geometry used by the local preview.
pub fn player_skin_packet(
    uuid: [u8; 16],
    skin: &render_api::StandardSkin,
    arm_size: &str,
    id: &str,
    name: &str,
) -> crate::Packet {
    let geometry = skin.geometry.as_ref();
    let cape = skin.cape.as_ref().filter(|cape| cape.is_valid());
    let cape_id = cape.map_or_else(String::new, cape_content_id);
    crate::Packet::new(PlayerSkin {
        uuid: uuid::Uuid::from_bytes(uuid),
        serialized_skin: SerializedSkin {
            id: id.into(),
            full_id: if cape_id.is_empty() {
                id.into()
            } else {
                format!("{id}_{cape_id}").into()
            },
            cape_image_data: cape.map_or_else(SerializedSkinImage::default, |cape| {
                SerializedSkinImage {
                    width: wire::U32LE(cape.width),
                    height: wire::U32LE(cape.height),
                    image_bytes: cape.rgba8.to_vec().into(),
                }
            }),
            cape_id: cape_id.into(),
            resource_patch: geometry
                .map_or_else(
                    || classic_skin_resource_patch(arm_size),
                    |source| source.resource_patch.to_string(),
                )
                .into(),
            image_data: SerializedSkinImage {
                width: wire::U32LE(skin.width),
                height: wire::U32LE(skin.height),
                image_bytes: skin.rgba8.to_vec().into(),
            },
            animated_image_data: geometry
                .into_iter()
                .flat_map(|source| source.animations.iter().map(animated_image))
                .collect(),
            geometry_data: geometry
                .map_or(ABSENT_GEOMETRY_DATA, |source| &*source.geometry_data)
                .into(),
            geometry_data_min_engine_version: DEFAULT_SKIN_GEOMETRY_ENGINE_VERSION.into(),
            arm_size: if arm_size == "slim" {
                SkinArmSize::Slim
            } else {
                SkinArmSize::Wide
            },
            is_primary_user: true,
            trusted_skin_flag: UNTRUSTED_SKIN_FLAG.into(),
            ..Default::default()
        },
        localized_new_skin_name: name.into(),
        localized_old_skin_name: wire::Str::default(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    /// Imported images are stored under a SHA-256 digest; Nukkit refuses skin IDs of 100 characters.
    #[test]
    fn imported_skin_ids_fit_server_limits_and_stay_distinct_per_image() {
        let digest = "0123456789abcdef".repeat(4);
        let other = "fedcba9876543210".repeat(4);
        let id = custom_skin_id(&digest);
        assert!(id.len() < 100, "{} characters: {id}", id.len());
        assert!(id.starts_with(CUSTOM_SKIN_PACK_ID));
        assert_eq!(id, custom_skin_id(&digest));
        assert_ne!(id, custom_skin_id(&other));
    }

    #[test]
    fn selected_skin_update_preserves_wire_pixels_geometry_and_model() {
        let skin = render_api::StandardSkin {
            width: render_api::CLASSIC_SKIN_SIDE as u32,
            height: render_api::CLASSIC_SKIN_SIDE as u32,
            rgba8: vec![7; render_api::CLASSIC_SKIN_SIDE * render_api::CLASSIC_SKIN_SIDE * 4]
                .into(),
            cape: Some(render_api::CapeImage {
                width: render_api::CAPE_DIMENSIONS[0].0,
                height: render_api::CAPE_DIMENSIONS[0].1,
                rgba8: vec![
                    63;
                    (render_api::CAPE_DIMENSIONS[0].0 * render_api::CAPE_DIMENSIONS[0].1 * 4)
                        as usize
                ]
                .into(),
            }),
            geometry: Some(Arc::new(render_api::SkinGeometrySource {
                resource_patch: "{\"geometry\":{\"default\":\"geometry.humanoid.customSlim\"}}"
                    .into(),
                geometry_data: "{\"geometry.humanoid.customSlim\":{}}".into(),
                animations: Arc::from([]),
            })),
        };
        let id = custom_skin_id("fixture");
        let packet = player_skin_packet([9; 16], &skin, "slim", &id, "Fixture");
        let mut packet = packet;
        set_skin_packet_engine_version(&mut packet, "1.12.0");
        let encoded = crate::encode(&packet).unwrap();
        let packet = crate::decode_batch(encoded).unwrap().pop().unwrap();
        let packets::Packet::PlayerSkin(wire) = *packet.data else {
            panic!("skin packet")
        };
        assert_eq!(*wire.uuid.as_bytes(), [9; 16]);
        assert_eq!(
            wire.serialized_skin.image_data.image_bytes,
            skin.rgba8.as_ref()
        );
        assert_eq!(wire.serialized_skin.arm_size, SkinArmSize::Slim);
        assert_eq!(
            wire.serialized_skin.geometry_data,
            &*skin.geometry.as_ref().unwrap().geometry_data
        );
        assert_eq!(
            wire.serialized_skin.geometry_data_min_engine_version,
            "1.12.0"
        );
        assert!(wire.serialized_skin.animation_data.is_empty());
        assert!(!wire.serialized_skin.is_persona);
        assert!(!wire.serialized_skin.is_premium);
        assert_eq!(wire.localized_new_skin_name, "Fixture");
        let cape = skin.cape.as_ref().unwrap();
        assert_eq!(
            wire.serialized_skin.cape_image_data.image_bytes,
            cape.rgba8.as_ref()
        );
        assert_eq!(
            (
                wire.serialized_skin.cape_image_data.width.0,
                wire.serialized_skin.cape_image_data.height.0
            ),
            (cape.width, cape.height)
        );
        assert_eq!(wire.serialized_skin.cape_id, cape_content_id(cape).as_str());
        assert_eq!(
            wire.serialized_skin.full_id,
            format!("{id}_{}", cape_content_id(cape)).as_str()
        );
    }

    #[test]
    fn absent_cape_clears_the_wire_image_and_identity() {
        let skin = render_api::StandardSkin {
            width: render_api::CLASSIC_SKIN_SIDE as u32,
            height: render_api::CLASSIC_SKIN_SIDE as u32,
            rgba8: vec![255; render_api::CLASSIC_SKIN_SIDE * render_api::CLASSIC_SKIN_SIDE * 4]
                .into(),
            cape: None,
            geometry: None,
        };
        let id = classic_skin_id("wide");
        let mut packet = player_skin_packet([1; 16], &skin, "wide", &id, "");
        set_skin_packet_uuid(&mut packet, [3; 16]);
        let packets::Packet::PlayerSkin(wire) = *packet.data else {
            panic!("skin packet")
        };
        assert_eq!(wire.uuid.as_bytes(), &[3; 16]);
        assert_eq!(wire.serialized_skin.cape_image_data.image_bytes.len(), 0);
        assert_eq!(wire.serialized_skin.cape_id, "");
        assert_eq!(wire.serialized_skin.id, classic_skin_id("wide").as_str());
        assert_eq!(
            wire.serialized_skin.full_id,
            classic_skin_id("wide").as_str()
        );
    }

    /// Bedrock Dedicated Server 1.26.61 drops the connection on an appearance update whose
    /// trusted-skin flag is empty, and its own updates spell an untrusted skin `false`.
    #[test]
    fn appearance_updates_mark_the_skin_untrusted() {
        let skin = render_api::StandardSkin {
            width: render_api::CLASSIC_SKIN_SIDE as u32,
            height: render_api::CLASSIC_SKIN_SIDE as u32,
            rgba8: vec![255; render_api::CLASSIC_SKIN_SIDE * render_api::CLASSIC_SKIN_SIDE * 4]
                .into(),
            cape: None,
            geometry: None,
        };
        let packet = player_skin_packet([1; 16], &skin, "wide", &classic_skin_id("wide"), "");
        let packet = crate::decode_batch(crate::encode(&packet).unwrap())
            .unwrap()
            .pop()
            .unwrap();
        let packets::Packet::PlayerSkin(wire) = *packet.data else {
            panic!("skin packet")
        };
        assert_eq!(wire.serialized_skin.trusted_skin_flag, "false");
    }

    /// Servers such as Dragonfly disconnect a player whose appearance update has unparsable
    /// geometry, so a classic skin changing its cape must still send JSON geometry.
    #[test]
    fn classic_skin_cape_change_sends_json_geometry() {
        let cape = render_api::CapeImage {
            width: render_api::CAPE_DIMENSIONS[0].0,
            height: render_api::CAPE_DIMENSIONS[0].1,
            rgba8: vec![
                9;
                (render_api::CAPE_DIMENSIONS[0].0 * render_api::CAPE_DIMENSIONS[0].1 * 4)
                    as usize
            ]
            .into(),
        };
        for cape in [Some(cape), None] {
            let skin = render_api::StandardSkin {
                width: render_api::CLASSIC_SKIN_SIDE as u32,
                height: render_api::CLASSIC_SKIN_SIDE as u32,
                rgba8: vec![255; render_api::CLASSIC_SKIN_SIDE * render_api::CLASSIC_SKIN_SIDE * 4]
                    .into(),
                cape,
                geometry: None,
            };
            let packet = player_skin_packet([1; 16], &skin, "wide", &classic_skin_id("wide"), "");
            let encoded = crate::encode(&packet).unwrap();
            let packet = crate::decode_batch(encoded).unwrap().pop().unwrap();
            let packets::Packet::PlayerSkin(wire) = *packet.data else {
                panic!("skin packet")
            };
            let geometry: serde_json::Value =
                serde_json::from_slice(wire.serialized_skin.geometry_data.as_ref())
                    .expect("geometry data is JSON");
            assert_eq!(geometry, serde_json::Value::Null);
        }
    }
}

//! Virtual container open/close events and client close packets (Bedrock 1.26.70+).

use std::sync::Arc;

use bedrock_protocol_1_26_70::enums::{
    VirtualContainerCloseCause as WireCause, VirtualContainerCloseKind as WireKind,
};
use bedrock_protocol_1_26_70::packets::{VirtualContainerClose, VirtualContainerOpen};
use bedrock_protocol_1_26_70::wire;

use super::{
    ContainerIdentity, InventoryEvent, InventoryPacketError, NetworkItemStack,
    normalize_item_descriptor,
};

/// Maximum slots one `VirtualContainerOpen` packet carries, pinned to the vendored codec.
pub const MAX_VIRTUAL_CONTAINER_SLOTS: usize = 54;
/// Maximum UTF-8 bytes one `VirtualContainerOpen` title carries, pinned to the vendored codec.
pub const MAX_VIRTUAL_CONTAINER_TITLE_BYTES: usize = 256;

/// Handshake phase of a `VirtualContainerClose` packet.
#[derive(Debug, Clone, Copy, Eq, PartialEq)]
pub enum VirtualContainerCloseKind {
    /// Server asks the client to close an open virtual container.
    Request,
    /// Client notifies the server that the virtual container closed or could not open.
    Closed,
    /// Server confirms the client's close after draining inventory work.
    Confirmed,
    /// Unrecognized wire discriminant preserved without disconnecting.
    Unknown(u8),
}

impl From<WireKind> for VirtualContainerCloseKind {
    fn from(value: WireKind) -> Self {
        match value {
            WireKind::Request => Self::Request,
            WireKind::Closed => Self::Closed,
            WireKind::Confirmed => Self::Confirmed,
            WireKind::Unknown(raw) => Self::Unknown(raw),
        }
    }
}

impl From<VirtualContainerCloseKind> for WireKind {
    fn from(value: VirtualContainerCloseKind) -> Self {
        match value {
            VirtualContainerCloseKind::Request => Self::Request,
            VirtualContainerCloseKind::Closed => Self::Closed,
            VirtualContainerCloseKind::Confirmed => Self::Confirmed,
            VirtualContainerCloseKind::Unknown(raw) => Self::Unknown(raw),
        }
    }
}

/// Reason a virtual container session closed or refused to open.
#[derive(Debug, Clone, Copy, Eq, PartialEq)]
pub enum VirtualContainerCloseCause {
    Unknown,
    UserClosed,
    ServerRequested,
    UserBusy,
    ClientNotReady,
    InvalidContents,
    UiCreationFailed,
    UiCancelled,
    Other(u8),
}

impl From<WireCause> for VirtualContainerCloseCause {
    fn from(value: WireCause) -> Self {
        match value {
            WireCause::Unknown => Self::Unknown,
            WireCause::UserClosed => Self::UserClosed,
            WireCause::ServerRequested => Self::ServerRequested,
            WireCause::UserBusy => Self::UserBusy,
            WireCause::ClientNotReady => Self::ClientNotReady,
            WireCause::InvalidContents => Self::InvalidContents,
            WireCause::UiCreationFailed => Self::UiCreationFailed,
            WireCause::UiCancelled => Self::UiCancelled,
            WireCause::Unknown2(raw) => Self::Other(raw),
        }
    }
}

impl From<VirtualContainerCloseCause> for WireCause {
    fn from(value: VirtualContainerCloseCause) -> Self {
        match value {
            VirtualContainerCloseCause::Unknown => Self::Unknown,
            VirtualContainerCloseCause::UserClosed => Self::UserClosed,
            VirtualContainerCloseCause::ServerRequested => Self::ServerRequested,
            VirtualContainerCloseCause::UserBusy => Self::UserBusy,
            VirtualContainerCloseCause::ClientNotReady => Self::ClientNotReady,
            VirtualContainerCloseCause::InvalidContents => Self::InvalidContents,
            VirtualContainerCloseCause::UiCreationFailed => Self::UiCreationFailed,
            VirtualContainerCloseCause::UiCancelled => Self::UiCancelled,
            VirtualContainerCloseCause::Other(raw) => Self::Unknown2(raw),
        }
    }
}

/// Opens a server-managed virtual container without a backing block or entity.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VirtualContainerOpenEvent {
    pub container: ContainerIdentity,
    pub session_id: u64,
    pub title: Arc<str>,
    pub slots: Arc<[NetworkItemStack]>,
}

/// Coordinates closing or rejecting one virtual container session.
#[derive(Debug, Clone, Copy, Eq, PartialEq)]
pub struct VirtualContainerCloseEvent {
    pub session_id: u64,
    pub kind: VirtualContainerCloseKind,
    pub cause: VirtualContainerCloseCause,
}

pub(crate) fn normalize_virtual_container_open(
    packet: VirtualContainerOpen,
) -> Result<InventoryEvent, InventoryPacketError> {
    if packet.session_id.0 == 0 {
        return Err(InventoryPacketError::InvalidVirtualContainerSessionId);
    }
    let count = packet.slots.len();
    if count == 0 || count > MAX_VIRTUAL_CONTAINER_SLOTS {
        return Err(InventoryPacketError::InvalidVirtualContainerSlotCount(
            count,
        ));
    }
    let slots = packet
        .slots
        .into_iter()
        .map(normalize_item_descriptor)
        .collect::<Result<Vec<_>, _>>()?;
    Ok(InventoryEvent::VirtualOpen(VirtualContainerOpenEvent {
        container: ContainerIdentity::window(i32::from(packet.container_id.0)),
        session_id: packet.session_id.0,
        title: Arc::from(packet.title.to_string_lossy()),
        slots: Arc::from(slots),
    }))
}

pub(crate) fn normalize_virtual_container_close(
    packet: VirtualContainerClose,
) -> Result<InventoryEvent, InventoryPacketError> {
    if packet.session_id.0 == 0 {
        return Err(InventoryPacketError::InvalidVirtualContainerSessionId);
    }
    Ok(InventoryEvent::VirtualClose(VirtualContainerCloseEvent {
        session_id: packet.session_id.0,
        kind: packet.kind.into(),
        cause: packet.cause.into(),
    }))
}

/// Builds a client-to-server `VirtualContainerClose` packet for one active or rejected session.
pub fn virtual_container_close_packet(
    session_id: u64,
    kind: VirtualContainerCloseKind,
    cause: VirtualContainerCloseCause,
) -> Result<crate::Packet, InventoryPacketError> {
    if session_id == 0 {
        return Err(InventoryPacketError::InvalidVirtualContainerSessionId);
    }
    Ok(crate::Packet::new(VirtualContainerClose {
        session_id: wire::VarULong(session_id),
        kind: kind.into(),
        cause: cause.into(),
    }))
}

#[cfg(test)]
mod tests {
    use bedrock_protocol_1_26_70::packets;
    use bedrock_protocol_1_26_70::types::NetworkItemStackDescriptorSerializedData;
    use bedrock_protocol_1_26_70::wire::{Decode, Encode};

    use super::*;
    use crate::{WorldEvent, into_world_event};

    #[test]
    fn virtual_container_open_limits_match_the_codec_schema() {
        let valid = VirtualContainerOpen {
            container_id: wire::U8(1),
            session_id: wire::VarULong(1),
            title: wire::Str::from("a".repeat(MAX_VIRTUAL_CONTAINER_TITLE_BYTES)),
            slots: vec![
                NetworkItemStackDescriptorSerializedData::default();
                MAX_VIRTUAL_CONTAINER_SLOTS
            ],
        };
        assert!(valid.encode_to_vec().is_ok());

        let too_many_slots = VirtualContainerOpen {
            slots: vec![
                NetworkItemStackDescriptorSerializedData::default();
                MAX_VIRTUAL_CONTAINER_SLOTS + 1
            ],
            ..valid.clone()
        };
        assert!(matches!(
            too_many_slots.encode_to_vec(),
            Err(wire::EncodeError::SchemaConstraint(_))
        ));

        let empty_slots = VirtualContainerOpen {
            slots: Vec::new(),
            ..valid.clone()
        };
        assert!(matches!(
            empty_slots.encode_to_vec(),
            Err(wire::EncodeError::SchemaConstraint(_))
        ));

        let oversized_title = VirtualContainerOpen {
            title: wire::Str::from("a".repeat(MAX_VIRTUAL_CONTAINER_TITLE_BYTES + 1)),
            ..valid
        };
        assert!(matches!(
            oversized_title.encode_to_vec(),
            Err(wire::EncodeError::SchemaConstraint(_))
        ));
    }

    #[test]
    fn virtual_container_open_and_close_normalize_through_world_dispatch() {
        let occupied = NetworkItemStackDescriptorSerializedData {
            id: wire::I16LE(7),
            stack_size: wire::U16LE(3),
            aux_value: wire::VarUInt(2),
            net_id_variant: Some(wire::ZigZag32(19)),
            block_runtime_id: wire::VarUInt(0),
            user_data_buffer: bytes::Bytes::new(),
        };
        let open = crate::Packet::new(VirtualContainerOpen {
            container_id: wire::U8(4),
            session_id: wire::VarULong(99),
            title: wire::Str::from("§eBedWars Shop"),
            slots: vec![
                occupied,
                NetworkItemStackDescriptorSerializedData::default(),
            ],
        });
        let Some(WorldEvent::Inventory(InventoryEvent::VirtualOpen(event))) =
            into_world_event(open, 0).unwrap()
        else {
            panic!("expected VirtualOpen world event");
        };
        assert_eq!(event.container, ContainerIdentity::window(4));
        assert_eq!(event.session_id, 99);
        assert_eq!(event.title.as_ref(), "§eBedWars Shop");
        assert_eq!(event.slots.len(), 2);
        assert_eq!(event.slots[0].network_id, 7);
        assert_eq!(event.slots[0].count, 3);
        assert_eq!(event.slots[0].stack_network_id, 19);
        assert!(event.slots[1].is_empty());

        let close = crate::Packet::new(VirtualContainerClose {
            session_id: wire::VarULong(99),
            kind: WireKind::Request,
            cause: WireCause::ServerRequested,
        });
        let Some(WorldEvent::Inventory(InventoryEvent::VirtualClose(event))) =
            into_world_event(close, 0).unwrap()
        else {
            panic!("expected VirtualClose world event");
        };
        assert_eq!(
            event,
            VirtualContainerCloseEvent {
                session_id: 99,
                kind: VirtualContainerCloseKind::Request,
                cause: VirtualContainerCloseCause::ServerRequested,
            }
        );
    }

    #[test]
    fn virtual_container_close_packet_round_trips_and_rejects_zero_session() {
        assert_eq!(
            virtual_container_close_packet(
                0,
                VirtualContainerCloseKind::Closed,
                VirtualContainerCloseCause::UserClosed,
            )
            .unwrap_err(),
            InventoryPacketError::InvalidVirtualContainerSessionId
        );
        let packet = virtual_container_close_packet(
            42,
            VirtualContainerCloseKind::Closed,
            VirtualContainerCloseCause::UserClosed,
        )
        .unwrap();
        let packets::Packet::VirtualContainerClose(close) = *packet.data else {
            panic!("expected VirtualContainerClose packet");
        };
        let decoded = VirtualContainerClose::decode_exact(&close.encode_to_vec().unwrap()).unwrap();
        assert_eq!(decoded.session_id.0, 42);
        assert_eq!(decoded.kind, WireKind::Closed);
        assert_eq!(decoded.cause, WireCause::UserClosed);
    }
}

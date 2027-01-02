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

/// Server-sent phase of a `VirtualContainerClose` packet the client acts on.
#[derive(Debug, Clone, Copy, Eq, PartialEq)]
pub enum VirtualContainerCloseKind {
    /// Server asks the client to close an open virtual container.
    Request,
    /// Server confirms the client's close after draining inventory work.
    Confirmed,
}

/// Reason the client gives when it closes or refuses a virtual container session.
#[derive(Debug, Clone, Copy, Eq, PartialEq)]
pub enum VirtualContainerCloseCause {
    UserClosed,
    ServerRequested,
    UserBusy,
    InvalidContents,
}

impl From<VirtualContainerCloseCause> for WireCause {
    fn from(value: VirtualContainerCloseCause) -> Self {
        match value {
            VirtualContainerCloseCause::UserClosed => Self::UserClosed,
            VirtualContainerCloseCause::ServerRequested => Self::ServerRequested,
            VirtualContainerCloseCause::UserBusy => Self::UserBusy,
            VirtualContainerCloseCause::InvalidContents => Self::InvalidContents,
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
        container: ContainerIdentity::window(super::raw_window_id(packet.container_id.0)?),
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
    let kind = match packet.kind {
        WireKind::Request => VirtualContainerCloseKind::Request,
        WireKind::Confirmed => VirtualContainerCloseKind::Confirmed,
        kind => {
            return Err(InventoryPacketError::UnexpectedVirtualContainerCloseKind(
                kind.to_raw(),
            ));
        }
    };
    Ok(InventoryEvent::VirtualClose(VirtualContainerCloseEvent {
        session_id: packet.session_id.0,
        kind,
    }))
}

/// Builds the client's `VirtualContainerClose(Closed)` packet for one active or rejected session.
pub fn virtual_container_close_packet(
    session_id: u64,
    cause: VirtualContainerCloseCause,
) -> Result<crate::Packet, InventoryPacketError> {
    if session_id == 0 {
        return Err(InventoryPacketError::InvalidVirtualContainerSessionId);
    }
    Ok(crate::Packet::new(VirtualContainerClose {
        session_id: wire::VarULong(session_id),
        kind: WireKind::Closed,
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
            title: wire::Str::from("Shop"),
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
            ..valid
        };
        assert!(matches!(
            empty_slots.encode_to_vec(),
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
            }
        );

        let client_kind = crate::Packet::new(VirtualContainerClose {
            session_id: wire::VarULong(99),
            kind: WireKind::Closed,
            cause: WireCause::UserClosed,
        });
        assert!(matches!(
            into_world_event(client_kind, 0),
            Err(crate::WorldPacketError::Inventory(
                InventoryPacketError::UnexpectedVirtualContainerCloseKind(1)
            ))
        ));
    }

    #[test]
    fn virtual_container_close_packet_round_trips_and_rejects_zero_session() {
        assert_eq!(
            virtual_container_close_packet(0, VirtualContainerCloseCause::UserClosed).unwrap_err(),
            InventoryPacketError::InvalidVirtualContainerSessionId
        );
        let packet =
            virtual_container_close_packet(42, VirtualContainerCloseCause::UserClosed).unwrap();
        let packets::Packet::VirtualContainerClose(close) = *packet.data else {
            panic!("expected VirtualContainerClose packet");
        };
        let decoded = VirtualContainerClose::decode_exact(&close.encode_to_vec().unwrap()).unwrap();
        assert_eq!(decoded.session_id.0, 42);
        assert_eq!(decoded.kind, WireKind::Closed);
        assert_eq!(decoded.cause, WireCause::UserClosed);
    }
}

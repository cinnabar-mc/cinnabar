//! The one-shot resource-pack handoff a login captures for the client to apply.

use zeroize::Zeroize;

use crate::session_wire::HandoffArchive;

/// A content-encryption key retained only while its archive is in memory; zeroed on drop.
pub struct ResourcePackContentKey(Vec<u8>);

impl ResourcePackContentKey {
    /// Borrows the key without formatting or copying it.
    pub fn expose(&self) -> &[u8] {
        &self.0
    }
}

impl Drop for ResourcePackContentKey {
    fn drop(&mut self) {
        self.0.zeroize();
    }
}

/// One verified compressed archive in server-selected application order.
/// It has no `Debug`, so diagnostic formatting cannot emit its content key.
pub struct ResourcePackArchive {
    pub pack_id: uuid::Uuid,
    pub version: String,
    pub sub_pack_name: String,
    pub archive: HandoffArchive,
    pub content_key: ResourcePackContentKey,
}

impl ResourcePackArchive {
    /// A locally sourced archive with no content key.
    pub fn unencrypted(
        pack_id: uuid::Uuid,
        version: String,
        sub_pack_name: String,
        archive: impl Into<HandoffArchive>,
    ) -> Self {
        Self::with_content_key(pack_id, version, sub_pack_name, archive, Vec::new())
    }

    /// An archive and the key its content is encrypted with.
    pub fn with_content_key(
        pack_id: uuid::Uuid,
        version: String,
        sub_pack_name: String,
        archive: impl Into<HandoffArchive>,
        key: Vec<u8>,
    ) -> Self {
        Self {
            pack_id,
            version,
            sub_pack_name,
            archive: archive.into(),
            content_key: ResourcePackContentKey(key),
        }
    }
}

/// Archives a login captured, in stack order; they are never parsed or applied here.
#[derive(Default)]
pub struct ResourcePackHandoff {
    archives: Vec<ResourcePackArchive>,
    required: bool,
    stack_required: bool,
    /// Packs a packet relay adds; validated apart, so they never fail a required server stack.
    relay_packs: Vec<crate::RelayPack>,
}

impl ResourcePackHandoff {
    /// A handoff of optional packs.
    pub fn from_archives(archives: Vec<ResourcePackArchive>) -> Self {
        Self {
            archives,
            required: false,
            stack_required: false,
            relay_packs: Vec::new(),
        }
    }

    /// Adds the packs a packet relay returned when the session started.
    pub fn with_relay_packs(mut self, packs: Vec<crate::RelayPack>) -> Self {
        self.relay_packs = packs;
        self
    }

    /// Takes the packet relay's packs, leaving the server's archives.
    pub fn take_relay_packs(&mut self) -> Vec<crate::RelayPack> {
        std::mem::take(&mut self.relay_packs)
    }

    /// Marks the packs server-required, so a client that cannot apply one refuses the join.
    pub fn with_required(mut self, required: bool) -> Self {
        self.required = required;
        self.stack_required = required;
        self
    }

    /// Distinguishes a required offer with an optional stack from a required stack.
    pub(super) fn with_stack_required(mut self, required: bool) -> Self {
        self.stack_required = required;
        self.required |= required;
        self
    }

    /// Whether the selected stack suppresses the player's global packs.
    pub fn stack_required(&self) -> bool {
        self.stack_required
    }

    /// Whether the offer or the stack required these packs.
    pub fn required(&self) -> bool {
        self.required
    }

    pub fn is_empty(&self) -> bool {
        self.archives.is_empty()
    }

    pub fn len(&self) -> usize {
        self.archives.len()
    }

    pub fn into_archives(self) -> Vec<ResourcePackArchive> {
        self.archives
    }
}

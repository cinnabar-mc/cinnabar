use super::{InventoryPendingState, PendingRequest, PlayerInventoryLedger};

#[derive(Debug, Clone, Copy)]
pub(super) enum PersonalWindow {
    Opening {
        generation: u64,
        admitted: bool,
    },
    /// The initial open was admitted; a recovery open has not left transport yet.
    Recovering {
        generation: u64,
    },
    Open {
        generation: u64,
    },
    Closing {
        generation: u64,
        /// The initial open has not received a server window yet.
        awaiting_open: bool,
    },
}

impl PersonalWindow {
    /// Identifies the screen generation that owns its predicted item gestures.
    pub(super) const fn generation(&self) -> u64 {
        match self {
            Self::Opening { generation, .. }
            | Self::Recovering { generation }
            | Self::Open { generation, .. }
            | Self::Closing { generation, .. } => *generation,
        }
    }
}

impl PlayerInventoryLedger {
    #[must_use]
    pub const fn personal_inventory_desired_open(&self) -> bool {
        self.controls.personal.desired_open
    }

    /// Whether the current storage-screen intent still wants its interface visible.
    #[must_use]
    pub const fn storage_inventory_desired_open(&self) -> bool {
        self.controls.storage.desired_open
    }

    /// Whether the open screen admits cell gestures now: either a server window is open, not
    /// closing, with its own cells (if it has any) bound to their contents, or the personal
    /// open request has left transport.
    #[must_use]
    pub fn screen_accepts_gestures(&self) -> bool {
        self.authority.is_some()
            && match &self.storage {
                Some(storage) => {
                    !storage.closing
                        && (storage.kind.open_cells().is_none() || storage.identity.is_some())
                }
                None => self.personal_generation_for_gesture().is_some(),
            }
    }

    /// Admits personal gestures only while the latest intent still wants this screen open.
    pub(super) fn personal_generation_for_gesture(&self) -> Option<u64> {
        if !self.controls.personal.desired_open {
            return None;
        }
        match self.personal {
            Some(
                PersonalWindow::Opening {
                    generation,
                    admitted: true,
                }
                | PersonalWindow::Open { generation, .. }
                | PersonalWindow::Recovering { generation },
            ) => Some(generation),
            _ => None,
        }
    }

    /// Keeps a closing screen's authority until its queued item returns have settled.
    pub(super) fn personal_close_pending(&self) -> bool {
        matches!(self.personal, Some(PersonalWindow::Closing { generation, .. })
            if self.personal_generation_pending(generation))
    }

    /// Whether retained item requests still belong to this personal window generation.
    pub(super) fn personal_generation_pending(&self, generation: u64) -> bool {
        self.pending_requests()
            .any(|request| request.personal_generation == Some(generation))
    }

    /// Holds this screen's mutations and close returns until its server window arrives.
    pub(super) fn personal_request_waits_for_open(&self, request: &PendingRequest) -> bool {
        if self.authority == Some(protocol::InventoryAuthority::Client)
            && self.controls.personal_open_omitted
        {
            return false;
        }
        self.controls.personal.confirmed.is_none()
            && self.personal.is_some_and(|personal| {
                request.personal_generation == Some(personal.generation())
                    && matches!(
                        personal,
                        PersonalWindow::Opening { .. }
                            | PersonalWindow::Recovering { .. }
                            | PersonalWindow::Closing {
                                awaiting_open: true,
                                ..
                            }
                    )
            })
    }

    /// Queues inventory input for the runtime actor selected when the user pressed it.
    pub fn request_personal_open(&mut self, target_runtime_id: u64) -> bool {
        self.request_open(target_runtime_id, None)
    }

    /// Queues inventory input for a ridden actor, whose window names it by `unique_id`.
    pub fn request_mount_open(&mut self, runtime_id: u64, unique_id: i64) -> bool {
        self.request_open(runtime_id, Some(unique_id))
    }

    /// Records the open's target and wants the screen shown; false when no open can be asked for.
    fn request_open(&mut self, target_runtime_id: u64, mount: Option<i64>) -> bool {
        if self.authority.is_none() || target_runtime_id == 0 || self.storage.is_some() {
            return false;
        }
        self.controls.personal_target = target_runtime_id;
        self.controls.mount_target = mount;
        self.controls.personal.desired_open = true;
        if let Some(PersonalWindow::Closing {
            generation,
            awaiting_open: true,
        }) = self.personal
            && self.controls.personal.sent.is_some()
        {
            self.personal = Some(PersonalWindow::Opening {
                generation,
                admitted: true,
            });
        }
        self.reconcile_personal();
        true
    }

    pub fn request_personal_close(&mut self) {
        if !self.controls.personal.desired_open {
            return;
        }
        let returning = if self.personal_generation_for_gesture().is_some() {
            self.return_crafting_on_close().unwrap_or_else(|error| {
                self.note_close_return_failure(error);
                true
            })
        } else {
            false
        };
        self.controls.personal.desired_open = false;
        self.controls.open_cancelled |= self.personal_open_unanswered();
        if let Some(personal) = self.personal {
            let generation = personal.generation();
            if !returning {
                self.abandon_requests(|pending| {
                    pending.personal_generation == Some(generation)
                        && pending.state == InventoryPendingState::AwaitingTransport
                });
            }
            let retained = match personal {
                PersonalWindow::Opening { admitted, .. } => Some(admitted || returning),
                PersonalWindow::Recovering { .. } => Some(true),
                _ => None,
            };
            if let Some(retained) = retained {
                self.personal = retained.then_some(PersonalWindow::Closing {
                    generation,
                    awaiting_open: true,
                });
            }
        }
        self.reconcile_personal();
    }

    /// Whether the server may still answer an open that left transport, even past its deadline.
    fn personal_open_unanswered(&self) -> bool {
        self.controls.open_sent()
            || matches!(
                self.personal,
                Some(
                    PersonalWindow::Opening { admitted: true, .. }
                        | PersonalWindow::Recovering { .. }
                )
            )
    }

    /// Drops an opening screen's gestures without changing its retained intent or wire request.
    pub(super) fn discard_pending_personal_open(&mut self) {
        let Some(
            PersonalWindow::Opening { generation, .. } | PersonalWindow::Recovering { generation },
        ) = self.personal
        else {
            return;
        };
        self.personal = None;
        self.abandon_requests(|pending| pending.personal_generation == Some(generation));
    }

    /// Resets transient screen windows, queues, cursor, and crafting state on death or respawn
    /// without queuing post-death return clicks.
    pub fn reset_for_death_or_respawn(&mut self) -> bool {
        let dirty = self.personal.is_some()
            || self.storage.is_some()
            || self.view.is_some()
            || self.controls.personal.desired_open
            || self.controls.personal.confirmed.is_some()
            || self.controls.personal.sent.is_some()
            || self.controls.storage.desired_open
            || self.controls.storage.confirmed.is_some()
            || self.controls.storage.sent.is_some()
            || self.controls.open_cancelled
            || self.controls.mount_target.is_some()
            || !self.pending_virtual_closes.is_empty()
            || !self.unconfirmed_virtual_closes.is_empty()
            || !self.queue.is_empty()
            || self.pending_world_drops != 0
            || self.pending_open_warnings != 0
            || self.confirmed.get(super::Cell::Cursor).is_some()
            || self.confirmed.get(super::Cell::CreatedOutput).is_some()
            || self
                .confirmed
                .occupied()
                .any(|(cell, _)| matches!(cell, super::Cell::Craft(_)));
        if !dirty {
            return false;
        }
        self.controls.personal.desired_open = false;
        self.controls.personal.confirmed = None;
        self.controls.personal.sent = None;
        self.controls.storage.desired_open = false;
        self.controls.storage.confirmed = None;
        self.controls.storage.sent = None;
        self.controls.open_cancelled = false;
        self.controls.mount_target = None;
        self.pending_virtual_closes.clear();
        self.unconfirmed_virtual_closes.clear();
        self.personal = None;
        self.view = None;
        self.discard_storage_window();
        self.queue.clear();
        self.pending_world_drops = 0;
        self.pending_open_warnings = 0;
        self.confirmed.take(super::Cell::Cursor);
        self.confirmed.clear_ui();
        self.refold();
        true
    }
}

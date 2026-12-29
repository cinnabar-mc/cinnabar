//! Skin selection work stays outside the frame loop; results publish atomically.

use launcher::dressing_room::{Action, DressingRoomView, SkinModel};
use std::sync::Arc;
use {super::*, launcher::install_layout::InstallLayout, launcher::menu::MenuAction};

#[cfg(target_arch = "wasm32")]
mod browser;
/// Command admission shared by the native and browser catalog executors.
const MAX_SKIN_COMMANDS: usize = 4;

mod editor;
#[cfg(any(target_arch = "wasm32", test))]
mod memory;
#[cfg(not(target_arch = "wasm32"))]
mod picker;
#[cfg(test)]
mod tests;

/// The player's skin, its dressing room and unsent skin updates.
#[derive(Debug)]
pub(super) struct SkinMenu {
    /// The client's own skin, cloned into every reconnection's `NetworkConfig`.
    pub(super) player_skin: crate::player_skin::LocalPlayerSkin,
    pub(super) dressing_room: Arc<DressingRoomView>,
    pub(super) dressing_room_worker: Option<Worker>,
    /// The focused Cosmetics control and its index as of the last poll. Equipping, removing and
    /// ownership changes reorder the controls around it.
    pub(super) focused_cosmetic: Option<(usize, MenuAction)>,
    /// Fallback pixels for catalog entries created before world assets were ready.
    pub(super) default_player_skin: Option<render_api::StandardSkin>,
    pub(super) skin_update_pending: bool,
    pub(super) skin_outbound: Option<(u64, protocol::Packet)>,
    pub(super) skin_packet_pending: Option<protocol::Packet>,
}

#[derive(Debug)]
pub(super) struct Worker {
    commands: crossbeam_channel::Sender<Job>,
    results: crossbeam_channel::Receiver<Outcome>,
    pending: usize,
    #[cfg(target_arch = "wasm32")]
    alive: Arc<std::sync::atomic::AtomicBool>,
}

#[derive(Debug)]
enum Job {
    Select(usize),
    Model(launcher::dressing_room::SkinModel),
    Import(Option<PathBuf>),
    Rename(usize, String),
    Delete(usize),
    SelectCape(Option<usize>),
    SelectCosmetic(Option<cosmetics::Item>),
    ImportCape(Option<PathBuf>),
    RenameCape(usize, String),
    DeleteCape(usize),
    Outfit(crate::player_skin::catalog::outfits::Edit),
    #[cfg(target_arch = "wasm32")]
    Pick(
        bool,
        crossbeam_channel::Receiver<Result<Vec<launcher::skin_import::picked::PickedFile>, String>>,
    ),
}

#[derive(Debug)]
struct Outcome {
    view: DressingRoomView,
    changed: bool,
    packet: Option<protocol::Packet>,
    completed_command: bool,
}

impl Outcome {
    /// Publishes an appearance update when pixels, model metadata or the selected skin ID change.
    fn new(
        view: &DressingRoomView,
        before: Option<render_api::StandardSkin>,
        previous_model: Option<(SkinModel, Arc<str>, String)>,
        uuid: [u8; 16],
        completed_command: bool,
    ) -> Self {
        let active = view.active_skin();
        let selected = view.selected_skin();
        let changed = before != active || previous_model != selected.map(selection_key);
        let mut packet = changed
            .then(|| {
                active.as_ref().zip(selected).map(|(skin, entry)| {
                    protocol::player_skin_packet(
                        uuid,
                        skin,
                        entry.model.arm_size(),
                        &crate::player_skin::selected_skin_id(entry),
                        &entry.name,
                    )
                })
            })
            .flatten();
        if let Some(packet) = &mut packet
            && let Some(selected) = selected
        {
            protocol::set_skin_packet_engine_version(packet, &selected.engine_version);
        }
        Self {
            view: view.clone(),
            changed,
            packet,
            completed_command,
        }
    }
}

/// Refreshes only the synthetic current entry, preserving catalog skins and cape choices.
fn refresh_default_entries(view: &mut DressingRoomView, default: &render_api::StandardSkin) {
    if !view
        .skins
        .iter()
        .any(|entry| entry.id == "current" && entry.skin.rgba8 != default.rgba8)
    {
        return;
    }
    for entry in Arc::make_mut(&mut view.skins)
        .iter_mut()
        .filter(|entry| entry.id == "current")
    {
        entry.skin.rgba8 = default.rgba8.clone();
        entry.skin.width = default.width;
        entry.skin.height = default.height;
    }
}

/// Returns the non-image selection state that must reach login and PlayerSkin together.
fn selection_key(
    entry: &launcher::dressing_room::DressingRoomSkin,
) -> (SkinModel, Arc<str>, String) {
    (
        entry.model,
        entry.engine_version.clone(),
        crate::player_skin::selected_skin_id(entry),
    )
}

impl Worker {
    #[cfg(not(target_arch = "wasm32"))]
    /// Starts the native catalog thread and its optional catalog refresh.
    fn start(
        layout: InstallLayout,
        fallback: crate::player_skin::LocalPlayerSkin,
    ) -> Result<Self, String> {
        Self::start_with_refresh(layout, fallback, |layout| {
            #[cfg(not(any(test, feature = "test-support")))]
            crate::player_skin::catalog::refresh_cosmetics(layout);
            #[cfg(not(any(test, feature = "test-support")))]
            crate::player_skin::catalog::refresh_default_capes(layout);
            #[cfg(any(test, feature = "test-support"))]
            let _ = layout;
        })
    }

    #[cfg(not(target_arch = "wasm32"))]
    /// Runs native I/O away from the frame loop while keeping command admission bounded.
    fn start_with_refresh(
        layout: InstallLayout,
        fallback: crate::player_skin::LocalPlayerSkin,
        refresh: impl FnOnce(&InstallLayout) + Send + 'static,
    ) -> Result<Self, String> {
        let (commands, incoming) = crossbeam_channel::bounded(MAX_SKIN_COMMANDS);
        let (outgoing, results) = crossbeam_channel::unbounded();
        std::thread::Builder::new()
            .name("skin-selection".to_owned())
            .spawn(move || {
                let mut view = crate::player_skin::catalog::load(&layout, &fallback);
                if outgoing
                    .send(Outcome::new(
                        &view,
                        Some(fallback.standard_skin()),
                        Some((
                            fallback.model(),
                            fallback.engine_version.clone(),
                            fallback.skin_id.clone(),
                        )),
                        fallback.local_uuid,
                        true,
                    ))
                    .is_err()
                {
                    return;
                }
                let (finished, mut cape_done) = crossbeam_channel::bounded(1);
                let cape_layout = layout.clone();
                if std::thread::Builder::new()
                    .name("cape-textures".to_owned())
                    .spawn(move || {
                        refresh(&cape_layout);
                        let _ = finished.send(());
                    })
                    .is_err()
                {
                    cape_done = crossbeam_channel::never();
                }
                loop {
                    let before = view.active_skin();
                    let previous_model = view.selected_skin().map(selection_key);
                    let completed_command = crossbeam_channel::select! {
                        recv(incoming)->job=>{
                            let Ok(job)=job else {break;};
                            view.message=apply_job(&layout,&mut view,job).err();
                            true
                        },
                        recv(cape_done)->done=>{
                            cape_done=crossbeam_channel::never();
                            if done.is_err() {continue;}
                            crate::player_skin::catalog::merge_default_capes(&layout,&mut view);
                            false
                        }
                    };
                    if outgoing
                        .send(Outcome::new(
                            &view,
                            before,
                            previous_model,
                            fallback.local_uuid,
                            completed_command,
                        ))
                        .is_err()
                    {
                        break;
                    }
                }
            })
            .map_err(|error| error.to_string())?;
        Ok(Self {
            commands,
            results,
            pending: 1,
        })
    }
}

#[cfg(not(target_arch = "wasm32"))]
/// Applies a native command through the durable catalog owner.
fn apply_job(layout: &InstallLayout, view: &mut DressingRoomView, job: Job) -> Result<(), String> {
    use crate::player_skin::catalog;
    match job {
        Job::Select(index) => catalog::select(layout, view, index),
        Job::Model(model) => catalog::set_model(layout, view, model),
        Job::Import(None) => catalog::import_picked(layout, view, &picker::skins()?),
        Job::Import(Some(path)) => catalog::import(layout, view, &path),
        Job::Rename(index, name) => catalog::rename(layout, view, index, &name),
        Job::Delete(index) => catalog::delete(layout, view, index),
        Job::SelectCape(index) => catalog::select_cape(layout, view, index),
        Job::SelectCosmetic(hat) => catalog::select_cosmetic(layout, view, hat),
        Job::ImportCape(None) => picker::cape().and_then(|path| {
            path.map_or(Ok(()), |path| {
                catalog::import_cape(layout, view, path.as_ref())
            })
        }),
        Job::ImportCape(Some(path)) => catalog::import_cape(layout, view, &path),
        Job::RenameCape(index, name) => catalog::rename_cape(layout, view, index, &name),
        Job::DeleteCape(index) => catalog::delete_cape(layout, view, index),
        Job::Outfit(edit) => catalog::outfits::edit(Some(layout), view, edit),
    }
}

/// A session-scoped sender that returns packets when transport is full or closed.
type SkinPacketSender<'a> =
    dyn Fn(u64, protocol::Packet) -> Result<(), client_session::PacketSendError> + 'a;

/// A gallery tile stays the same control when its item becomes owned or stops being so.
fn same_cosmetics_control(a: MenuAction, b: MenuAction) -> bool {
    let tile = |action| match action {
        MenuAction::DressingRoom(
            Action::SelectCosmetic(Some(item)) | Action::InspectCosmetic(item),
        ) => Some(item.id()),
        _ => None,
    };
    a == b || tile(a).is_some_and(|id| tile(b) == Some(id))
}

impl MenuRuntime {
    /// Replaces the startup fallback with the validated carrier skin before joins are admitted.
    pub fn refresh_default_player_skin(&mut self, skin: render_api::StandardSkin) {
        let Some(default) = self.skins.default_player_skin.as_mut() else {
            return;
        };
        *default = skin;
        refresh_default_entries(Arc::make_mut(&mut self.skins.dressing_room), default);
        if self.skins.player_skin.refresh_default_player_skin(default) {
            self.skins.skin_update_pending = true;
            self.skins.skin_packet_pending = None;
            self.skins.skin_outbound = None;
        }
    }

    pub(super) fn ensure_dressing_room(&mut self) {
        if self.skins.dressing_room_worker.is_some() {
            return;
        }
        match Worker::start(self.layout.clone(), self.skins.player_skin.clone()) {
            Ok(worker) => {
                self.skins.dressing_room_worker = Some(worker);
                Arc::make_mut(&mut self.skins.dressing_room).busy = true;
            }
            Err(error) => Arc::make_mut(&mut self.skins.dressing_room).message = Some(error),
        }
    }

    fn queue_skin_job(&mut self, job: Job) {
        self.ensure_dressing_room();
        let Some(worker) = self.skins.dressing_room_worker.as_mut() else {
            return;
        };
        match worker.commands.try_send(job) {
            Ok(()) => {
                worker.pending += 1;
                let view = Arc::make_mut(&mut self.skins.dressing_room);
                view.busy = true;
                view.message = None;
            }
            Err(_) => {
                Arc::make_mut(&mut self.skins.dressing_room).message =
                    Some("Please wait for the current skin change to finish.".to_owned())
            }
        }
    }

    pub(super) fn activate_dressing_room(&mut self, action: Action) {
        if self.skins.dressing_room.busy && action != Action::Cancel {
            return;
        }
        self.skins.focused_cosmetic = None;
        match action {
            Action::SetSection(section) => {
                let view = Arc::make_mut(&mut self.skins.dressing_room);
                view.section = section;
                view.inspected_cosmetic = None;
                view.inspected_player = None;
                self.text.field = None;
                self.nav.hovered = None;
                self.nav.pressed = None;
                self.nav.focused = 0;
            }
            Action::SetCosmeticCategory(category) => {
                Arc::make_mut(&mut self.skins.dressing_room).cosmetic_category = category;
                self.focus_slot_tab(category);
            }
            Action::ToggleOwnedCosmetics => {
                let view = Arc::make_mut(&mut self.skins.dressing_room);
                view.owned_cosmetics_only = !view.owned_cosmetics_only;
            }
            Action::InspectCosmetic(item) => {
                Arc::make_mut(&mut self.skins.dressing_room).inspected_cosmetic = Some(item);
            }
            Action::InspectPlayer(key) => {
                let room = Arc::make_mut(&mut self.skins.dressing_room);
                room.inspected_player = room
                    .nearby_looks
                    .iter()
                    .any(|look| look.key == key)
                    .then_some(key);
            }
            Action::SearchCosmetics => {}
            Action::SaveOutfit => self.begin_skin_editor(
                self.skins.dressing_room.outfits.len(),
                launcher::dressing_room::SkinEditorMode::Rename,
                launcher::dressing_room::SkinEditorTarget::Outfit,
            ),
            Action::ApplyOutfit(index) => self.queue_skin_job(Job::Outfit(
                crate::player_skin::catalog::outfits::Edit::Apply(index),
            )),
            Action::RenameOutfit(index) => self.begin_skin_editor(
                index,
                launcher::dressing_room::SkinEditorMode::Rename,
                launcher::dressing_room::SkinEditorTarget::Outfit,
            ),
            Action::DeleteOutfit(index) => self.begin_skin_editor(
                index,
                launcher::dressing_room::SkinEditorMode::Delete,
                launcher::dressing_room::SkinEditorTarget::Outfit,
            ),
            Action::ClearCosmeticSlot(category) => {
                if let Some(item) = self.skins.dressing_room.worn_cosmetic(category) {
                    self.queue_skin_job(Job::SelectCosmetic(Some(item)));
                }
            }
            Action::Select(index) => self.queue_skin_job(Job::Select(index)),
            Action::Import => self.queue_skin_job(Job::Import(None)),
            Action::ImportCape => self.queue_skin_job(Job::ImportCape(None)),
            Action::SelectCape(index) => self.queue_skin_job(Job::SelectCape(index)),
            Action::SelectCosmetic(Some(item)) | Action::ToggleDescribedCosmetic(item) => {
                self.toggle_cosmetic(item);
            }
            Action::SelectCosmetic(None) => self.queue_skin_job(Job::SelectCosmetic(None)),
            Action::SetModel(model) => self.queue_skin_job(Job::Model(model)),
            Action::BeginRename(index) => self.begin_skin_editor(
                index,
                launcher::dressing_room::SkinEditorMode::Rename,
                launcher::dressing_room::SkinEditorTarget::Skin,
            ),
            Action::BeginDelete(index) => self.begin_skin_editor(
                index,
                launcher::dressing_room::SkinEditorMode::Delete,
                launcher::dressing_room::SkinEditorTarget::Skin,
            ),
            Action::BeginRenameCape(index) => self.begin_skin_editor(
                index,
                launcher::dressing_room::SkinEditorMode::Rename,
                launcher::dressing_room::SkinEditorTarget::Cape,
            ),
            Action::BeginDeleteCape(index) => self.begin_skin_editor(
                index,
                launcher::dressing_room::SkinEditorMode::Delete,
                launcher::dressing_room::SkinEditorTarget::Cape,
            ),
            Action::SaveRename => self.save_skin_name(),
            Action::ConfirmDelete => self.confirm_skin_delete(),
            Action::Cancel => self.cancel_skin_editor(),
        }
    }

    /// Keeps filtering tied to the bounded text editor, including IME commits and paste.
    pub(super) fn sync_cosmetic_query(&mut self) {
        Arc::make_mut(&mut self.skins.dressing_room).cosmetic_query =
            self.text.cosmetic_query.as_str().to_owned();
    }

    /// The Cosmetics control that keyboard focus was last moved to.
    fn focused_cosmetics_control(&self) -> Option<MenuAction> {
        let room = &self.skins.dressing_room;
        if self.nav.screen != MenuScreen::DressingRoom
            || room.section != launcher::dressing_room::DressingRoomSection::Cosmetics
            || room.editor.is_some()
        {
            return None;
        }
        match self.skins.focused_cosmetic {
            Some((index, action)) if index == self.nav.focused => Some(action),
            _ => self.wardrobe_focus().get(self.nav.focused).copied(),
        }
    }

    /// Keeps focus on `focused` wherever it moved. Once it is gone, focus goes to the harmless
    /// ownership switch, so repeating a removal cannot remove another item.
    fn restore_cosmetics_focus(&mut self, focused: Option<MenuAction>) {
        self.skins.focused_cosmetic = focused.and_then(|focused| {
            let actions = self.wardrobe_focus();
            let index = actions
                .iter()
                .position(|action| same_cosmetics_control(*action, focused))
                .or_else(|| {
                    actions.iter().position(|action| {
                        *action == MenuAction::DressingRoom(Action::ToggleOwnedCosmetics)
                    })
                })?;
            Some((index, actions[index]))
        });
        if let Some((index, _)) = self.skins.focused_cosmetic {
            self.nav.focused = index;
        }
    }

    /// Describes an item and queues equipping or removing it.
    fn toggle_cosmetic(&mut self, item: cosmetics::Item) {
        Arc::make_mut(&mut self.skins.dressing_room).inspected_cosmetic = Some(item);
        self.queue_skin_job(Job::SelectCosmetic(Some(item)));
    }

    /// Leaves focus on the slot tab just chosen, where confirming again changes nothing.
    fn focus_slot_tab(&mut self, category: launcher::dressing_room::CosmeticCategory) {
        self.nav.hovered = None;
        self.nav.pressed = None;
        let action = MenuAction::DressingRoom(Action::SetCosmeticCategory(category));
        self.nav.focused = self
            .dressing_room_focus()
            .iter()
            .position(|candidate| *candidate == action)
            .unwrap_or_default();
        self.nav.navigation_focus.record_input(Some(action));
    }

    /// Uses the same skin importer as the Dressing Room file picker.
    #[cfg(any(test, feature = "developer-control"))]
    pub fn import_skin_path(&mut self, path: PathBuf) {
        if self.skins.dressing_room.editor.is_some() {
            return;
        }
        self.queue_skin_job(Job::Import(Some(path)));
    }

    #[cfg(any(test, feature = "developer-control"))]
    pub fn import_cape_path(&mut self, path: PathBuf) {
        if self.skins.dressing_room.editor.is_none() {
            self.queue_skin_job(Job::ImportCape(Some(path)));
        }
    }

    /// Publishes completed appearance work to local state and retries the current skin packet.
    pub fn poll_dressing_room(
        &mut self,
        mut local: Option<&mut crate::player_skin::LocalPlayerSkin>,
        stream: Option<&mut chunk_pipeline::WorldStream>,
        send: Option<&SkinPacketSender<'_>>,
        session: u64,
    ) {
        #[cfg(not(any(test, feature = "test-support")))]
        self.ensure_dressing_room();
        let focused = self.focused_cosmetics_control();
        if let Some(worker) = self.skins.dressing_room_worker.as_mut() {
            for _ in 0..MAX_SKIN_COMMANDS + 2 {
                let Ok(mut result) = worker.results.try_recv() else {
                    break;
                };
                if let Some(default) = &self.skins.default_player_skin {
                    let before = result.view.active_skin();
                    refresh_default_entries(&mut result.view, default);
                    if before != result.view.active_skin() {
                        result = Outcome::new(
                            &result.view,
                            Some(self.skins.player_skin.standard_skin()),
                            Some((
                                self.skins.player_skin.model(),
                                self.skins.player_skin.engine_version.clone(),
                                self.skins.player_skin.skin_id.clone(),
                            )),
                            self.skins.player_skin.local_uuid,
                            result.completed_command,
                        );
                    }
                }
                if result.completed_command {
                    worker.pending = worker.pending.saturating_sub(1);
                }
                result.view.busy = worker.pending != 0;
                result.view.section = self.skins.dressing_room.section;
                result.view.cosmetic_category = self.skins.dressing_room.cosmetic_category;
                result.view.owned_cosmetics_only = self.skins.dressing_room.owned_cosmetics_only;
                result.view.cosmetic_query = self.skins.dressing_room.cosmetic_query.clone();
                result.view.inspected_cosmetic = self.skins.dressing_room.inspected_cosmetic;
                result.view.nearby_looks = self.skins.dressing_room.nearby_looks.clone();
                result.view.inspected_player = self.skins.dressing_room.inspected_player;
                if !result.completed_command {
                    result.view.editor = self.skins.dressing_room.editor.clone();
                    result.view.message = self.skins.dressing_room.message.clone();
                } else if result.view.message.is_some() {
                    result.view.editor = self.skins.dressing_room.editor.clone();
                } else if self.skins.dressing_room.editor.is_some() {
                    self.text.field = None;
                    self.nav.focused = 0;
                }
                if result.changed
                    && let Some(selected) = result.view.selected_skin()
                {
                    if let Some(active) = result.view.active_skin() {
                        self.skins
                            .player_skin
                            .set_selection(&active, selected.model);
                        self.skins.player_skin.default_fallback =
                            selected.id == "current" && self.skins.default_player_skin.is_some();
                        self.skins.player_skin.skin_id =
                            crate::player_skin::selected_skin_id(selected);
                        self.skins.player_skin.engine_version = selected.engine_version.clone();
                    }
                    self.skins.skin_update_pending = true;
                    self.skins.skin_outbound = None;
                    self.skins.skin_packet_pending = result.packet;
                }
                if self.skins.player_skin.cosmetics
                    != cosmetics::resolve(&result.view.selected_cosmetics, cosmetics::owns)
                {
                    self.skins.player_skin.cosmetics =
                        cosmetics::resolve(&result.view.selected_cosmetics, cosmetics::owns);
                    if let Some(local) = local.as_deref_mut() {
                        local
                            .cosmetics
                            .clone_from(&self.skins.player_skin.cosmetics);
                    }
                }
                self.skins.dressing_room = Arc::new(result.view);
            }
        }
        self.restore_cosmetics_focus(focused);
        // Account grant changes also update an already-open wardrobe without a new appearance job.
        let resolved = cosmetics::resolve(
            &self.skins.dressing_room.selected_cosmetics,
            cosmetics::owns,
        );
        if self.skins.player_skin.cosmetics != resolved {
            self.skins.player_skin.cosmetics = resolved;
            if let Some(local) = local.as_deref_mut() {
                local
                    .cosmetics
                    .clone_from(&self.skins.player_skin.cosmetics);
            }
        }
        if !self.skins.skin_update_pending {
            self.flush_skin_packet(send);
            return;
        }
        if let Some(local) = local {
            *local = self.skins.player_skin.clone();
        }
        let Some(stream) = stream else {
            self.skins.skin_update_pending =
                self.is_connecting() && self.skins.skin_packet_pending.is_some();
            if !self.skins.skin_update_pending {
                self.skins.skin_packet_pending = None;
            }
            return;
        };
        let authority = stream.authority();
        let uuid = authority
            .actor(authority.local_player_runtime_id())
            .and_then(|actor| match &actor.kind {
                protocol::ActorKind::Player { uuid, .. } => Some(*uuid),
                _ => None,
            })
            .unwrap_or(self.skins.player_skin.local_uuid);
        if let Some(mut profile) = stream
            .authority()
            .actor_player_profile(stream.local_player_runtime_id())
            .cloned()
        {
            profile.skin = self.skins.player_skin.player_skin();
            stream.update_local_player_skin(&profile);
        }
        if session == 0 {
            return;
        }
        let Some(mut packet) = self.skins.skin_packet_pending.take() else {
            return;
        };
        protocol::set_skin_packet_uuid(&mut packet, uuid);
        self.skins.skin_update_pending = false;
        self.skins.skin_outbound = Some((session, packet));
        self.flush_skin_packet(send);
    }

    /// Whether a skin change is being prepared by the worker or waits to reach the server.
    pub(super) fn skin_change_in_progress(&self) -> bool {
        self.skins
            .dressing_room_worker
            .as_ref()
            .is_some_and(|worker| worker.pending != 0)
            || self.skins.skin_update_pending
            || self.skins.skin_outbound.is_some()
            || self.skins.skin_packet_pending.is_some()
    }

    /// Retains a skin packet only while the current sender reports backpressure.
    fn flush_skin_packet(&mut self, send: Option<&SkinPacketSender<'_>>) {
        let Some(send) = send else { return };
        let Some((session, packet)) = self.skins.skin_outbound.take() else {
            return;
        };
        match send(session, packet) {
            Ok(()) | Err(client_session::PacketSendError::Closed(_)) => {}
            Err(client_session::PacketSendError::Full(packet)) => {
                self.skins.skin_outbound = Some((session, packet))
            }
        }
    }

    /// Whether the open inspector needs the world's authenticated cosmetic observations.
    pub fn inspecting_cosmetics(&self) -> bool {
        self.is_visible()
            && self.screen() == MenuScreen::DressingRoom
            && self.skins.dressing_room.section
                == launcher::dressing_room::DressingRoomSection::Inspector
    }

    /// The latest visible looks, used to leave the menu clean on idle frames.
    pub fn inspected_players(&self) -> &[launcher::dressing_room::PlayerLook] {
        &self.skins.dressing_room.nearby_looks
    }

    /// Installs visible looks and discards a selection on departure or withdrawal.
    pub fn set_inspected_players(&mut self, looks: Vec<launcher::dressing_room::PlayerLook>) {
        let focused = self.wardrobe_focus().get(self.nav.focused).copied();
        let room = Arc::make_mut(&mut self.skins.dressing_room);
        room.nearby_looks = looks.into();
        if room.inspected_look().is_none() {
            room.inspected_player = None;
        }
        if let Some(action @ MenuAction::DressingRoom(Action::InspectPlayer(_))) = focused {
            self.nav.focused = self
                .wardrobe_focus()
                .iter()
                .position(|candidate| *candidate == action)
                .unwrap_or_default();
        }
    }

    /// The model for this open wardrobe, or the worn cosmetics elsewhere.
    pub fn wardrobe_preview_cosmetics(&self) -> std::borrow::Cow<'_, [cosmetics::Item]> {
        let worn = &self.skins.player_skin.cosmetics;
        if self.is_visible() && self.screen() == MenuScreen::DressingRoom {
            self.skins.dressing_room.preview_cosmetics(worn)
        } else {
            std::borrow::Cow::Borrowed(worn)
        }
    }

    pub(super) fn dressing_room_focus(&self) -> Vec<MenuAction> {
        if let Some(editor) = &self.skins.dressing_room.editor {
            if self.skins.dressing_room.busy {
                return vec![MenuAction::DressingRoom(Action::Cancel)];
            }
            return match editor.mode {
                launcher::dressing_room::SkinEditorMode::Rename => {
                    let mut actions = vec![
                        MenuAction::DressingRoom(Action::Cancel),
                        MenuAction::EditSkinName,
                    ];
                    if !editor.draft.trim().is_empty() {
                        actions.push(MenuAction::DressingRoom(Action::SaveRename));
                    }
                    actions
                }
                launcher::dressing_room::SkinEditorMode::Delete => vec![
                    MenuAction::DressingRoom(Action::Cancel),
                    MenuAction::DressingRoom(Action::ConfirmDelete),
                ],
            };
        }
        self.wardrobe_focus()
    }

    /// The wardrobe's controls in reading order. A pending change disables them but keeps them
    /// listed, so confirming twice repeats a blocked control instead of pressing Back.
    fn wardrobe_focus(&self) -> Vec<MenuAction> {
        let mut actions = vec![MenuAction::AddBack];
        actions.extend(
            launcher::dressing_room::DressingRoomSection::ALL
                .into_iter()
                .filter(|section| *section != self.skins.dressing_room.section)
                .map(|section| MenuAction::DressingRoom(Action::SetSection(section))),
        );
        if self.skins.dressing_room.section == launcher::dressing_room::DressingRoomSection::Capes {
            actions.extend([
                MenuAction::DressingRoom(Action::ImportCape),
                MenuAction::DressingRoom(Action::SelectCape(None)),
            ]);
            actions.extend(
                (0..self.skins.dressing_room.capes.len())
                    .map(|index| MenuAction::DressingRoom(Action::SelectCape(Some(index)))),
            );
            if let Some(index) = self.skins.dressing_room.selected_cape.filter(|index| {
                self.skins
                    .dressing_room
                    .capes
                    .get(*index)
                    .is_some_and(|entry| entry.imported)
            }) {
                actions.extend([
                    MenuAction::DressingRoom(Action::BeginRenameCape(index)),
                    MenuAction::DressingRoom(Action::BeginDeleteCape(index)),
                ]);
            }
            return actions;
        }
        if self.skins.dressing_room.section
            == launcher::dressing_room::DressingRoomSection::Cosmetics
        {
            actions.extend(
                self.skins
                    .dressing_room
                    .cosmetic_focus()
                    .into_iter()
                    .map(MenuAction::DressingRoom),
            );
            return actions;
        }
        if self.skins.dressing_room.section == launcher::dressing_room::DressingRoomSection::Outfits
        {
            actions.extend(
                self.skins
                    .dressing_room
                    .outfit_focus()
                    .map(MenuAction::DressingRoom),
            );
            return actions;
        }
        if self.skins.dressing_room.section
            == launcher::dressing_room::DressingRoomSection::Inspector
        {
            actions.extend(
                self.skins
                    .dressing_room
                    .nearby_looks
                    .iter()
                    .map(|look| MenuAction::DressingRoom(Action::InspectPlayer(look.key))),
            );
            return actions;
        }
        actions.push(MenuAction::DressingRoom(Action::Import));
        actions.extend(
            (0..self.skins.dressing_room.skins.len())
                .map(|index| MenuAction::DressingRoom(Action::Select(index))),
        );
        if self
            .skins
            .dressing_room
            .selected_skin()
            .is_some_and(|skin| skin.imported)
        {
            actions.extend(
                [
                    launcher::dressing_room::SkinModel::Classic,
                    launcher::dressing_room::SkinModel::Slim,
                ]
                .into_iter()
                .filter(|model| {
                    self.skins
                        .dressing_room
                        .selected_skin()
                        .is_some_and(|selected| {
                            selected.model != SkinModel::Custom && selected.model != *model
                        })
                })
                .map(|model| MenuAction::DressingRoom(Action::SetModel(model))),
            );
            if let Some(index) = self.skins.dressing_room.selected {
                actions.extend([
                    MenuAction::DressingRoom(Action::BeginRename(index)),
                    MenuAction::DressingRoom(Action::BeginDelete(index)),
                ]);
            }
        }
        actions
    }
}

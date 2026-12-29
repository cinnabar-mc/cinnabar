//! Modal editing shares the launcher's bounded text editor and focus ownership.

use crate::player_skin::catalog::outfits::Edit;
use launcher::dressing_room::{SkinEditor, SkinEditorMode, SkinEditorTarget};
use {
    super::*,
    launcher::menu::{MenuAction, MenuField},
};

impl MenuRuntime {
    pub(in crate::menu) fn skin_editor_blocks(&self, action: MenuAction) -> bool {
        if matches!(
            action,
            MenuAction::OpenSignInLink
                | MenuAction::CancelSignIn
                | MenuAction::CloseSignIn
                | MenuAction::StartSignIn
        ) && self.sign_in_focus().is_some()
        {
            return false;
        }
        if self.skins.dressing_room.busy && action == MenuAction::EditSkinName {
            return true;
        }
        self.skins.dressing_room.editor.is_some()
            && !matches!(
                action,
                MenuAction::EditSkinName
                    | MenuAction::AddBack
                    | MenuAction::DressingRoom(
                        Action::SaveRename | Action::ConfirmDelete | Action::Cancel
                    )
            )
    }

    pub(super) fn begin_skin_editor(
        &mut self,
        index: usize,
        mode: SkinEditorMode,
        target: SkinEditorTarget,
    ) {
        let name = match target {
            SkinEditorTarget::Skin => self
                .skins
                .dressing_room
                .skins
                .get(index)
                .filter(|entry| entry.imported)
                .map(|entry| entry.name.clone()),
            SkinEditorTarget::Cape => self
                .skins
                .dressing_room
                .capes
                .get(index)
                .filter(|entry| entry.imported)
                .map(|entry| entry.name.clone()),
            SkinEditorTarget::Outfit => {
                let room = &self.skins.dressing_room;
                room.outfits
                    .get(index)
                    .map(|outfit| outfit.name.clone())
                    .or_else(|| {
                        (mode == SkinEditorMode::Rename
                            && index == room.outfits.len()
                            && index < launcher::dressing_room::MAX_OUTFITS
                            && room.selected.is_some())
                        .then(String::new)
                    })
            }
        };
        let Some(name) = name else {
            return;
        };
        self.text.skin_name.set_text(&name);
        let draft = self.text.skin_name.as_str().to_owned();
        let view = Arc::make_mut(&mut self.skins.dressing_room);
        view.editor = Some(SkinEditor {
            index,
            mode,
            draft,
            target,
        });
        view.message = None;
        self.nav.hovered = None;
        self.nav.pressed = None;
        self.nav.focused = usize::from(mode == SkinEditorMode::Rename);
        if mode == SkinEditorMode::Rename {
            self.focus_field(MenuField::SkinName);
        } else {
            self.text.field = None;
        }
    }

    pub(in crate::menu) fn sync_skin_name_draft(&mut self) {
        if let Some(editor) = Arc::make_mut(&mut self.skins.dressing_room).editor.as_mut()
            && editor.mode == SkinEditorMode::Rename
        {
            editor.draft = self.text.skin_name.as_str().to_owned();
        }
    }

    pub(super) fn save_skin_name(&mut self) {
        let Some(editor) = self
            .skins
            .dressing_room
            .editor
            .as_ref()
            .filter(|editor| editor.mode == SkinEditorMode::Rename)
        else {
            return;
        };
        let name = self.text.skin_name.as_str().to_owned();
        let job = match editor.target {
            SkinEditorTarget::Skin => Job::Rename(editor.index, name),
            SkinEditorTarget::Cape => Job::RenameCape(editor.index, name),
            SkinEditorTarget::Outfit => Job::Outfit(Edit::Name(editor.index, name)),
        };
        self.queue_skin_job(job);
    }

    pub(super) fn confirm_skin_delete(&mut self) {
        let Some(editor) = self
            .skins
            .dressing_room
            .editor
            .as_ref()
            .filter(|editor| editor.mode == SkinEditorMode::Delete)
        else {
            return;
        };
        self.queue_skin_job(match editor.target {
            SkinEditorTarget::Skin => Job::Delete(editor.index),
            SkinEditorTarget::Cape => Job::DeleteCape(editor.index),
            SkinEditorTarget::Outfit => Job::Outfit(Edit::Delete(editor.index)),
        });
    }

    pub(super) fn cancel_skin_editor(&mut self) {
        let Some(editor) = Arc::make_mut(&mut self.skins.dressing_room).editor.take() else {
            return;
        };
        self.text.field = None;
        self.nav.hovered = None;
        self.nav.pressed = None;
        let action = MenuAction::DressingRoom(match (editor.target, editor.mode) {
            (SkinEditorTarget::Skin, SkinEditorMode::Rename) => Action::BeginRename(editor.index),
            (SkinEditorTarget::Skin, SkinEditorMode::Delete) => Action::BeginDelete(editor.index),
            (SkinEditorTarget::Cape, SkinEditorMode::Rename) => {
                Action::BeginRenameCape(editor.index)
            }
            (SkinEditorTarget::Cape, SkinEditorMode::Delete) => {
                Action::BeginDeleteCape(editor.index)
            }
            (SkinEditorTarget::Outfit, SkinEditorMode::Rename) => {
                if editor.index == self.skins.dressing_room.outfits.len() {
                    Action::SaveOutfit
                } else {
                    Action::RenameOutfit(editor.index)
                }
            }
            (SkinEditorTarget::Outfit, SkinEditorMode::Delete) => {
                Action::DeleteOutfit(editor.index)
            }
        });
        self.nav.focused = self
            .focus_actions()
            .iter()
            .position(|candidate| *candidate == action)
            .unwrap_or(0);
    }
}

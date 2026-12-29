//! Frame-safe polling of launcher-host persistent login state.

use super::SessionController;
use launcher::install_layout::InstallLayout;
use protocol::ClientRandomId;
use std::sync::mpsc::TryRecvError;

impl SessionController {
    /// Retains an ID already loaded before direct-connection startup.
    pub(crate) fn with_client_random_id(mut self, id: Option<ClientRandomId>) -> Self {
        self.client_random_id = id;
        self
    }

    /// Makes the next join load the ID again, since the player may have started another Minecraft profile
    /// or answered the import since the last one.
    pub(super) fn forget_client_random_id(&mut self) {
        self.client_random_id = None;
        self.client_id_load = None;
    }

    /// Starts at most one storage worker; the transfers a join follows reuse its successful result.
    pub(super) fn prepare_client_random_id(
        &mut self,
        layout: &InstallLayout,
    ) -> Result<(), String> {
        if self.client_random_id.is_none() && self.client_id_load.is_none() {
            self.client_id_load = Some(
                launcher_host::client_random_id::load_async(layout.clone())
                    .map(std::sync::Mutex::new)
                    .map_err(|error| format!("Could not load login client ID: {error}"))?,
            );
        }
        Ok(())
    }

    /// Takes only a ready storage result; pending I/O never waits on the calling frame.
    pub(super) fn poll_client_random_id(&mut self) -> Result<Option<ClientRandomId>, String> {
        if let Some(id) = self.client_random_id {
            return Ok(Some(id));
        }
        let Some(receiver) = self.client_id_load.as_mut() else {
            return Err("Login client ID loading was not started".to_owned());
        };
        let receiver = receiver
            .get_mut()
            .expect("only the session owner accesses the storage receiver");
        let result = match receiver.try_recv() {
            Err(TryRecvError::Empty) => return Ok(None),
            Err(TryRecvError::Disconnected) => Err(std::io::Error::other("storage worker stopped")),
            Ok(result) => result,
        };
        self.client_id_load = None;
        let id = result.map_err(|error| format!("Could not load login client ID: {error}"))?;
        self.client_random_id = Some(id);
        Ok(Some(id))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;

    #[test]
    fn pending_storage_does_not_wait_and_ready_id_survives_join_replacement() {
        let mut controller = SessionController::default();
        let (sender, receiver) = mpsc::channel();
        controller.client_id_load = Some(std::sync::Mutex::new(receiver));
        assert_eq!(controller.poll_client_random_id().unwrap(), None);
        let id = ClientRandomId::new(i64::MIN).unwrap();
        sender.send(Ok(id)).unwrap();
        assert_eq!(controller.poll_client_random_id().unwrap(), Some(id));
        controller.next_generation();
        assert_eq!(controller.poll_client_random_id().unwrap(), Some(id));
        assert!(controller.client_id_load.is_none());
    }

    /// The saved ID stands in for a Minecraft profile's: both are read by the same load.
    #[test]
    fn a_chosen_join_reads_the_id_again_and_its_transfers_keep_it() {
        use launcher::install_layout::{InstallEnvironment, Platform};
        let root = tempfile::tempdir().unwrap();
        let layout = InstallLayout::resolve(
            Platform::Linux,
            &InstallEnvironment {
                executable: root.path().join("target/debug/cinnabar"),
                user_root: None,
                home: Some(root.path().join("home")),
                local_app_data: None,
                xdg_config_home: None,
                xdg_data_home: None,
                xdg_runtime_dir: None,
            },
        )
        .unwrap();
        let save = |id: &str| {
            std::fs::create_dir_all(&layout.user_data_root).unwrap();
            std::fs::write(layout.user_data_root.join("clientId.txt"), id).unwrap();
        };
        let login = |controller: &mut SessionController| {
            controller.prepare_client_random_id(&layout).unwrap();
            let mut id = None;
            test_time::eventually("the login client ID loads", || {
                id = controller.poll_client_random_id().unwrap();
                id.is_some()
            });
            id.unwrap().get()
        };
        let mut controller = SessionController::default();
        controller.begin_fresh_transfer_chain();
        save("11");
        assert_eq!(login(&mut controller), 11);
        save("22");
        controller.next_generation();
        assert_eq!(
            login(&mut controller),
            11,
            "a transfer changed the login ID"
        );
        controller.begin_fresh_transfer_chain();
        assert_eq!(login(&mut controller), 22);
    }

    #[test]
    fn failed_storage_does_not_publish_an_id_and_allows_another_attempt() {
        let mut controller = SessionController::default();
        let (sender, receiver) = mpsc::channel();
        controller.client_id_load = Some(std::sync::Mutex::new(receiver));
        sender
            .send(Err(std::io::Error::other("write failed")))
            .unwrap();
        assert!(
            controller
                .poll_client_random_id()
                .unwrap_err()
                .contains("write failed")
        );
        assert!(controller.client_random_id.is_none());
        assert!(controller.client_id_load.is_none());
        let (sender, receiver) = mpsc::channel();
        controller.client_id_load = Some(std::sync::Mutex::new(receiver));
        let id = ClientRandomId::new(-7).unwrap();
        sender.send(Ok(id)).unwrap();
        assert_eq!(controller.poll_client_random_id().unwrap(), Some(id));
    }
}

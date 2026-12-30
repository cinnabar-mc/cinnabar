//! Change-driven profile images share the account worker's visibility configuration.
use super::{LauncherAccount, Snapshot};
use bridge::{CinnabarApiConfig, contract::CinnabarProfileSkin};
use std::{
    path::Path,
    sync::{Arc, Mutex},
    time::Duration,
};

#[derive(Default)]
pub(super) struct Selection(Option<Arc<CinnabarProfileSkin>>);

impl Selection {
    /// Coalesces replacements while the account worker is busy.
    fn set(&mut self, skin: CinnabarProfileSkin) {
        if self.0.as_deref() != Some(&skin) {
            self.0 = Some(Arc::new(skin));
        }
    }

    /// Shares a pending image only when its content differs from the acknowledged one.
    fn pending(&self, sent: Option<&Arc<CinnabarProfileSkin>>) -> Option<Arc<CinnabarProfileSkin>> {
        self.0
            .as_ref()
            .filter(|skin| sent.is_none_or(|last| !Arc::ptr_eq(skin, last) && *skin != last))
            .cloned()
    }
}

impl LauncherAccount {
    /// Keeps the latest profile image for the next account control pass.
    pub fn set_cinnabar_profile_skin(&self, skin: CinnabarProfileSkin) {
        self.with(|snapshot| snapshot.profile_skin.set(skin));
    }
}

/// Applies visibility before the image, retrying unacknowledged changes on the next pass.
pub(super) fn sync(
    runtime: &tokio::runtime::Runtime,
    socket_dir: &Path,
    shared: &Mutex<Snapshot>,
    sent_config: &mut Option<CinnabarApiConfig>,
    sent_skin: &mut Option<Arc<CinnabarProfileSkin>>,
) {
    let (config, skin) = {
        let mut snapshot = shared.lock().unwrap_or_else(|poison| poison.into_inner());
        let Some(config) = snapshot.cinnabar_api.clone() else {
            return;
        };
        (
            snapshot.directory.describe(config),
            snapshot.profile_skin.pending(sent_skin.as_ref()),
        )
    };
    if sent_config.as_ref() != Some(&config) {
        let sent = runtime.block_on(async {
            tokio::time::timeout(
                Duration::from_secs(2),
                bridge::configure_cinnabar_api(socket_dir, &config),
            )
            .await
        });
        // A lost reply leaves the core's state unknown, so resend even after a reversal.
        *sent_config = matches!(sent, Ok(Ok(()))).then_some(config);
        if sent_config.is_none() {
            return;
        }
    }
    if let Some(skin) = skin {
        let sent = runtime.block_on(async {
            tokio::time::timeout(
                Duration::from_secs(2),
                bridge::set_cinnabar_profile_skin(socket_dir, &skin),
            )
            .await
        });
        *sent_skin = matches!(sent, Ok(Ok(()))).then_some(skin);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn profile_skin_coalesces_changes_and_retries_until_acknowledged() {
        let mut selection = Selection::default();
        let mut skin = CinnabarProfileSkin {
            png_base64: "first".into(),
            slim: false,
        };
        selection.set(skin.clone());
        skin.png_base64 = "latest".into();
        selection.set(skin.clone());
        let sent = selection.pending(None).unwrap();
        assert_eq!(*sent, skin);
        assert!(Arc::ptr_eq(&selection.pending(None).unwrap(), &sent));
        selection.set(skin.clone());
        assert!(selection.pending(Some(&sent)).is_none());
        skin.slim = true;
        selection.set(skin.clone());
        assert_eq!(selection.pending(Some(&sent)).as_deref(), Some(&skin));
        selection.set((*sent).clone());
        assert!(selection.pending(Some(&sent)).is_none());
    }
}

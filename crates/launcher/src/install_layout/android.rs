//! Android installs have no executable-relative layout; the activity supplies its private roots.

use std::{
    path::{Path, PathBuf},
    sync::OnceLock,
};

use super::{InstallLayout, LayoutError};

static CONFIGURED: OnceLock<InstallLayout> = OnceLock::new();

impl InstallLayout {
    /// Private app files hold settings, data and the unpacked prep kit; helpers stay in the
    /// APK's native-library directory, the only place Android lets an app execute files.
    #[must_use]
    pub fn android(files_dir: &Path, core_executable: PathBuf, shaderpack_worker: PathBuf) -> Self {
        let resource_root = files_dir.join("resources");
        let runtime_root = files_dir.join("run");
        Self {
            installed: true,
            compiled_assets: resource_root.join("assets"),
            physics_registry: resource_root
                .join("assets")
                .join(assets::carriers::physics_registry_basename()),
            resource_root,
            core_executable,
            shaderpack_worker,
            user_config_root: files_dir.join("config"),
            user_data_root: files_dir.join("data"),
            transient_runtime_root: runtime_root.clone(),
            runtime_root,
        }
    }
}

/// Records the Android activity's layout for [`InstallLayout::discover`]; it cannot change
/// within a process.
pub fn configure_android(layout: InstallLayout) -> Result<(), LayoutError> {
    if *CONFIGURED.get_or_init(|| layout.clone()) == layout {
        Ok(())
    } else {
        Err(LayoutError::AndroidReconfigured)
    }
}

pub(super) fn discover() -> Result<InstallLayout, LayoutError> {
    CONFIGURED
        .get()
        .cloned()
        .map(InstallLayout::with_prepared_assets)
        .ok_or(LayoutError::AndroidUnconfigured)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Carriers are prepared into private data, while helpers run from the native directory.
    #[test]
    fn android_separates_private_data_from_executable_helpers() {
        let files = Path::new("/data/user/0/app/files");
        let core = Path::new("/data/app/lib/arm64/libbedrock_core.so");
        let worker = core.with_file_name("libshaderpack_worker.so");
        let layout = InstallLayout::android(files, core.to_path_buf(), worker.clone())
            .with_prepared_assets();
        assert!(layout.is_installed());
        assert_eq!(layout.core_executable, core);
        assert_eq!(layout.shaderpack_worker, worker);
        assert_eq!(layout.prep_kit(), files.join("resources/prep-kit"));
        assert_eq!(layout.compiled_assets, files.join("data/assets/compiled"));
        assert_eq!(layout.user_config_root, files.join("config"));
        assert!(layout.transient_runtime_root().starts_with(files));
    }
}

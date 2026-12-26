//! iOS apps have a read-only bundle and one private container; the app host supplies both.

use std::{
    path::{Path, PathBuf},
    sync::OnceLock,
};

use super::{InstallLayout, LayoutError};
use assets::carriers::{Recipe, startup::delivery::startup_carriers};

static CONFIGURED: OnceLock<InstallLayout> = OnceLock::new();

/// The IPA ships physics separately and the client can use diagnostic world textures.
fn required_carriers() -> impl Iterator<Item = &'static str> {
    startup_carriers()
        .filter(|carrier| !matches!(carrier.recipe, Recipe::BlockPhysics | Recipe::World))
        .map(|carrier| carrier.output)
}

/// Choose a whole set before the normal decoders validate its contents.
fn has_carriers(directory: &Path) -> bool {
    required_carriers().all(|name| {
        directory
            .join(name)
            .metadata()
            .is_ok_and(|file| file.is_file() && file.len() > 0)
    })
}

impl InstallLayout {
    /// Prefer the bundle's assets, then a complete set copied into the app's Documents/data.
    /// Both mirror `.local/` so iOS never starts the desktop preparation helper.
    #[must_use]
    pub fn ios(resource_root: PathBuf, container: &Path, executable: PathBuf) -> Self {
        let documents = container.join("Documents");
        let runtime_root = container.join("tmp/run");
        let mut layout = Self {
            compiled_assets: resource_root.join("assets/compiled"),
            physics_registry: resource_root
                .join("assets")
                .join(assets::carriers::physics_registry_basename()),
            resource_root,
            shaderpack_worker: executable.clone(),
            core_executable: executable,
            user_config_root: documents.join("config"),
            user_data_root: documents.join("data"),
            transient_runtime_root: runtime_root.clone(),
            runtime_root,
        };
        let prepared = layout.prepared_assets_dir();
        if has_carriers(&prepared) && !has_carriers(&layout.compiled_assets) {
            // The pack follows its carriers. The pinned physics registry stays in the IPA.
            layout.resource_root = layout.user_data_root.clone();
            layout.compiled_assets = prepared;
        }
        layout
    }
}

/// Records the iOS host's layout for [`InstallLayout::discover`]; it cannot change within a
/// process.
pub fn configure_ios(layout: InstallLayout) -> Result<(), LayoutError> {
    if *CONFIGURED.get_or_init(|| layout.clone()) == layout {
        Ok(())
    } else {
        Err(LayoutError::IosReconfigured)
    }
}

/// Returns the layout supplied by the iOS host, or reports missing configuration.
pub(super) fn discover() -> Result<InstallLayout, LayoutError> {
    CONFIGURED
        .get()
        .cloned()
        .ok_or(LayoutError::IosUnconfigured)
}

#[cfg(test)]
mod tests {
    use super::*;
    use assets::carriers::startup::{
        AssetPathSource, atmosphere_asset_path, select_asset_path_with_default,
    };
    use std::fs;

    /// The off-device IPA helper must reject the same incomplete sets as the launcher.
    #[test]
    fn ipa_inputs_match_ios_startup() {
        let manifest: serde_json::Value =
            serde_json::from_str(include_str!("../../../../packaging/ios/runtime.json")).unwrap();
        assert_eq!(
            manifest["required_carriers"],
            serde_json::json!(required_carriers().collect::<Vec<_>>())
        );
    }

    /// The startup decoders own content validation.
    fn stage_carriers(directory: &Path) {
        fs::create_dir_all(directory).unwrap();
        for name in required_carriers() {
            fs::write(directory.join(name), b"fixture").unwrap();
        }
    }

    /// A complete bundle wins even if a prior install left carriers in Documents.
    #[test]
    fn ios_reads_bundled_carriers_and_writes_only_to_its_container() {
        let root = tempfile::tempdir().unwrap();
        let bundle = root
            .path()
            .join("private/var/containers/Bundle/Application/X/Cinnabar.app");
        let resources = bundle.join("local");
        let container = root
            .path()
            .join("private/var/mobile/Containers/Data/Application/Y");
        let executable = bundle.join("Cinnabar");
        stage_carriers(&resources.join("assets/compiled"));
        stage_carriers(&container.join("Documents/data/assets/compiled"));
        let layout = InstallLayout::ios(resources.clone(), &container, executable.clone())
            .with_prepared_assets();
        assert!(!layout.is_installed());
        assert_eq!(layout.compiled_assets, resources.join("assets/compiled"));
        assert_eq!(
            layout.vanilla_pack_dir(),
            resources.join(super::super::vanilla_pack_relative())
        );
        assert!(layout.physics_registry.starts_with(&resources));
        assert_eq!(layout.core_executable, executable);
        for written in [
            layout.user_config_root.clone(),
            layout.user_data_root.clone(),
            layout.log_dir(),
            layout.auth_cache(),
            layout.transient_runtime_root().to_path_buf(),
        ] {
            assert!(written.starts_with(&container), "{}", written.display());
        }
    }

    /// A guest's home can be separate from the host's Documents/Applications tree.
    #[test]
    fn livecontainer_uses_one_complete_set_from_the_guest_home() {
        let root = tempfile::tempdir().unwrap();
        let host = root
            .path()
            .join("private/var/mobile/Containers/Data/Application/Host/Documents");
        let bundle = host.join("Applications/app.cinnabar.client.app");
        let resources = bundle.join("local");
        let guest = host.join("Data/Application/Guest");
        let resolve = || InstallLayout::ios(resources.clone(), &guest, bundle.join("Cinnabar"));
        let bundled = resolve();
        let prepared = bundled.prepared_assets_dir();
        stage_carriers(&prepared);
        let data = guest.join("Documents/data");
        let pack = data.join(super::super::vanilla_pack_relative());
        fs::create_dir_all(&pack).unwrap();

        let layout = resolve().with_prepared_assets();
        assert!(!layout.is_installed());
        assert_eq!(layout.compiled_assets, data.join("assets/compiled"));
        assert!(atmosphere_asset_path(&layout.world_assets()).is_file());
        assert_eq!(layout.vanilla_pack_dir(), pack);
        assert_eq!(layout.physics_registry, bundled.physics_registry);
        assert_eq!(layout.core_executable, bundle.join("Cinnabar"));
        assert_eq!(layout.log_dir(), data.join("logs"));
        assert_eq!(layout.transient_runtime_root(), guest.join("tmp/run"));

        stage_carriers(&bundled.compiled_assets);
        assert_eq!(resolve(), bundled);
        fs::remove_file(atmosphere_asset_path(&bundled.world_assets())).unwrap();
        assert_eq!(resolve(), layout);
        fs::remove_file(prepared.join(assets::carriers::ACTOR.output)).unwrap();
        assert_eq!(resolve(), bundled);
    }

    /// An explicit world path selects every sibling carrier even with a prepared default.
    #[test]
    fn ios_asset_override_precedes_the_prepared_directory() {
        let root = tempfile::tempdir().unwrap();
        let home = root.path().join("guest");
        stage_carriers(&home.join("Documents/data/assets/compiled"));
        let bundle = root.path().join("Cinnabar.app");
        let layout = InstallLayout::ios(bundle.join("local"), &home, bundle.join("Cinnabar"));
        let world = layout.world_assets();
        assert!(world.starts_with(layout.prepared_assets_dir()));
        let custom = root.path().join("override/custom.mcbea");
        let selected =
            select_asset_path_with_default(None, Some(custom.clone().into_os_string()), &world);
        assert_eq!(selected.source, AssetPathSource::Environment);
        assert_eq!(selected.path, custom);
        assert_eq!(
            atmosphere_asset_path(&selected.path),
            custom.with_file_name(assets::carriers::ATMOSPHERE.output)
        );
        assert_eq!(
            select_asset_path_with_default(None, Some(Default::default()), &world).path,
            world
        );
    }
}

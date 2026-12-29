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

/// Startup decoders validate file contents after path selection.
fn nonempty_file(path: &Path) -> bool {
    path.metadata()
        .is_ok_and(|file| file.is_file() && file.len() > 0)
}

/// Carriers must come from a single directory.
fn has_carriers(directory: &Path) -> bool {
    required_carriers().all(|name| nonempty_file(&directory.join(name)))
}

impl InstallLayout {
    /// The complete sets of carriers supplied with the app, most preferred first: the bundle's,
    /// then one copied into its Documents/data. Both mirror `.local/`; nothing here says that
    /// either fits this build.
    #[must_use]
    pub fn ios_supplied(
        resource_root: PathBuf,
        container: &Path,
        executable: PathBuf,
    ) -> Vec<Self> {
        let bundled = Self::ios_bundled(resource_root, container, executable);
        // The pack follows its carriers. The pinned physics registry stays in the IPA.
        let copied = Self {
            resource_root: bundled.user_data_root.clone(),
            compiled_assets: bundled.prepared_assets_dir(),
            ..bundled.clone()
        };
        // Setup keeps only the pack's textures there, so a manifest marks a copied pack.
        let copied_pack = nonempty_file(&copied.vanilla_pack_dir().join("manifest.json"));
        [(bundled, true), (copied, copied_pack)]
            .into_iter()
            .filter(|(layout, pack)| *pack && has_carriers(&layout.compiled_assets))
            .map(|(layout, _)| layout)
            .collect()
    }

    /// Carriers that first-run setup prepares in Documents/data from the bundle's prep kit.
    #[must_use]
    pub fn ios(resource_root: PathBuf, container: &Path, executable: PathBuf) -> Self {
        let mut layout = Self::ios_bundled(resource_root, container, executable);
        layout.installed = true;
        layout.compiled_assets = layout.prepared_assets_dir();
        layout
    }

    /// The read-only bundle's resources with the container's writable roots.
    fn ios_bundled(resource_root: PathBuf, container: &Path, executable: PathBuf) -> Self {
        let documents = container.join("Documents");
        let runtime_root = container.join("tmp/run");
        Self {
            installed: false,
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
        }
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
    use super::{super::vanilla_pack_relative, *};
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

    /// Mark the pinned pack present without copying game content.
    fn stage_pack(root: &Path) {
        let pack = root.join(vanilla_pack_relative());
        fs::create_dir_all(&pack).unwrap();
        fs::write(pack.join("manifest.json"), b"{}").unwrap();
    }

    /// The bundle comes first even if a prior install left carriers in Documents.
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
        stage_pack(&resources);
        stage_carriers(&container.join("Documents/data/assets/compiled"));
        stage_pack(&container.join("Documents/data"));
        let supplied =
            InstallLayout::ios_supplied(resources.clone(), &container, executable.clone());
        assert_eq!(supplied.len(), 2);
        let layout = supplied[0].clone().with_prepared_assets();
        assert!(!layout.is_installed());
        assert_eq!(layout.compiled_assets, resources.join("assets/compiled"));
        assert_eq!(
            layout.vanilla_pack_dir(),
            resources.join(vanilla_pack_relative())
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

    /// A partial copy must not hide the bundled language list and textures.
    #[test]
    fn carriers_copied_without_their_pack_are_not_offered() {
        let root = tempfile::tempdir().unwrap();
        let bundle = root.path().join("Cinnabar.app");
        let home = root.path().join("guest");
        let supplied =
            || InstallLayout::ios_supplied(bundle.join("local"), &home, bundle.join("Cinnabar"));
        let data = home.join("Documents/data");
        stage_carriers(&data.join("assets/compiled"));
        assert!(supplied().is_empty());

        let pack = data.join(vanilla_pack_relative());
        fs::create_dir_all(&pack).unwrap();
        fs::write(pack.join("manifest.json"), b"").unwrap();
        assert!(supplied().is_empty());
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
        let supplied =
            || InstallLayout::ios_supplied(resources.clone(), &guest, bundle.join("Cinnabar"));
        let data = guest.join("Documents/data");
        let prepared = data.join("assets/compiled");
        stage_carriers(&prepared);
        stage_pack(&data);

        let [copied] = supplied().try_into().unwrap();
        let layout = copied.clone().with_prepared_assets();
        assert!(!layout.is_installed());
        assert_eq!(layout.compiled_assets, prepared);
        assert!(atmosphere_asset_path(&layout.world_assets()).is_file());
        assert_eq!(
            layout.vanilla_pack_dir(),
            data.join(vanilla_pack_relative())
        );
        assert!(layout.physics_registry.starts_with(&resources));
        assert_eq!(layout.core_executable, bundle.join("Cinnabar"));
        assert_eq!(layout.log_dir(), data.join("logs"));
        assert_eq!(layout.transient_runtime_root(), guest.join("tmp/run"));

        let bundled = resources.join("assets/compiled");
        stage_carriers(&bundled);
        let both = supplied();
        assert_eq!(both.len(), 2);
        assert_eq!(both[0].compiled_assets, bundled);
        assert_eq!(both[1], copied);
        fs::remove_file(atmosphere_asset_path(&both[0].world_assets())).unwrap();
        assert_eq!(supplied(), [copied]);
        fs::remove_file(prepared.join(assets::carriers::ACTOR.output)).unwrap();
        assert!(supplied().is_empty());
    }

    /// An explicit world path selects every sibling carrier even with a prepared default.
    #[test]
    fn ios_asset_override_precedes_the_prepared_directory() {
        let bundle = Path::new("/bundle/Cinnabar.app");
        let layout = InstallLayout::ios(
            bundle.join("local"),
            Path::new("/home"),
            bundle.join("Cinnabar"),
        );
        let world = layout.world_assets();
        assert!(world.starts_with(layout.prepared_assets_dir()));
        let custom = PathBuf::from("/override/custom.mcbea");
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

    /// Setup reads the kit from the signed bundle but must write everything to the container,
    /// even when the bundle or Documents holds carriers from another build.
    #[test]
    fn prepared_carriers_live_in_the_container_while_the_kit_stays_in_the_bundle() {
        let root = tempfile::tempdir().unwrap();
        let resources = root.path().join("Cinnabar.app/local");
        let home = root.path().join("home");
        stage_carriers(&resources.join("assets/compiled"));
        stage_pack(&resources);
        let layout = InstallLayout::ios(
            resources.clone(),
            &home,
            root.path().join("Cinnabar.app/Cinnabar"),
        );
        assert!(layout.is_installed());
        assert_eq!(layout.prep_kit(), resources.join("prep-kit"));
        assert!(layout.physics_registry.starts_with(&resources));
        let data = home.join("Documents/data");
        assert_eq!(layout.compiled_assets, data.join("assets/compiled"));
        assert_eq!(layout.compiled_assets, layout.prepared_assets_dir());
        assert_eq!(layout.prepare_workspace(), data.join("prepare"));
        assert_eq!(
            layout.vanilla_pack_dir(),
            data.join(vanilla_pack_relative())
        );
    }
}

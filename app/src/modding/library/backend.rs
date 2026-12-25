//! Canonical package and runtime authority for the portable mod-library worker.

use crate::modding::registration::{removal, selection};
use launcher::mods::{Action, InstalledMod, Permission, Status};
use launcher_host::mod_library::port::{Backend, Retirement, Selection};
use std::path::{Path, PathBuf};

pub(super) struct AppBackend;

impl Selection for selection::Registered {
    /// Returns the runtime's retained source identity.
    fn component(&self) -> &Path {
        &self.entry.component
    }
    /// Reads enabled state directly from the canonical entry.
    fn enabled(&self) -> bool {
        self.entry.enabled
    }
    /// Preserves request- and reload-matched runtime status.
    fn status(&self) -> Status {
        self.status.clone()
    }
}

impl Retirement for removal::Permit {
    /// Checks that the runtime has not advanced beyond the retired generation.
    fn confirm(&self) -> Result<(), String> {
        self.confirm()
    }
    /// Protects settings paths still retained by live runtime instances.
    fn shared_companion(&self, path: &Path) -> bool {
        self.shared_companion(path)
    }
}

/// A capability's description with the names `granted` limits it to and any different ones
/// the mod now requests, so players see exactly what they allow.
fn description(
    capability: &mod_host::Capability,
    requested: Option<&mod_host::ModGrants>,
    granted: Option<&mod_host::ModGrants>,
) -> String {
    let [requested, granted] =
        [requested, granted].map(|grants| grants.map_or(&[][..], capability.values));
    let mut description = capability.description.trim().to_owned();
    if !granted.is_empty() {
        description += &format!(" Allowed: {}.", granted.join(", "));
    }
    if !requested.is_empty() && requested != granted {
        description += &format!(" Requested: {}.", requested.join(", "));
    }
    description
}

impl Backend for AppBackend {
    type Registered = selection::Registered;
    type Declarations = (
        Option<mod_host::ModGrants>,
        ui::mod_metadata::ModMetadata,
        bool,
    );
    type Receipt = selection::Receipt;
    type Permit = removal::Permit;
    const MOD_API_REVISIONS_JSON: &'static str = mod_api::COMPATIBILITY_REVISIONS_JSON;
    const HOST_REVISION: &'static str = diagnostics::session::COMMIT;
    const MAX_SOURCE_BYTES: usize = mod_host::packet_mod::MAX_PACKET_MOD_BYTES;

    /// Uses the same schema and matched statuses as the registration watcher.
    fn registered(directory: &Path) -> Vec<Self::Registered> {
        selection::registered(directory)
    }
    /// Keeps declarations opaque to the service and uses the canonical parser.
    fn declarations(path: &Path) -> Self::Declarations {
        let bytes = mod_host::read_source(path).ok();
        let packet = bytes.as_deref().is_some_and(mod_host::handles_packets);
        match bytes.as_deref().map(mod_host::declarations_snapshot) {
            Some(Ok(declared)) => (declared.requested.ok().flatten(), declared.metadata, packet),
            _ => (None, Default::default(), packet),
        }
    }
    /// Builds permissions from the grant declaration without maintaining another capability list.
    ///
    /// A marketplace card offers only its requested capabilities and shows the grants the host
    /// leaves after capping them to that request.
    fn describe(
        item: &mut InstalledMod,
        declared: &Self::Declarations,
        current: Option<&Self::Registered>,
    ) {
        let (requested, metadata, packet) = declared;
        let ceiling = item
            .marketplace()
            .then(|| requested.clone().unwrap_or_default());
        let grants = current.map(|current| {
            let mut grants = current.entry.applicable_grants();
            if let Some(ceiling) = &ceiling {
                grants.cap(ceiling);
            }
            grants
        });
        let grants = grants.as_ref();
        item.metadata = metadata.clone();
        item.permissions = mod_host::ModGrants::CAPABILITIES
            .iter()
            .map(|capability| Permission {
                applicable: capability.applies_to(*packet)
                    && ceiling.as_ref().is_none_or(capability.enabled),
                name: capability.label.into(),
                description: description(capability, requested.as_ref(), grants),
                enabled: grants.is_some_and(capability.enabled),
                requested: requested.as_ref().map(capability.enabled),
                requested_allowed: requested.as_ref().is_some_and(|requested| {
                    grants.is_some_and(|grants| (capability.requested_allowed)(grants, requested))
                }),
                requested_values: requested.as_ref().map_or_else(Vec::new, |requested| {
                    (capability.values)(requested).to_vec()
                }),
                sensitive: capability.sensitive,
            })
            .collect();
    }
    /// Retains regular-file, link and package-size admission checks.
    fn read_source(path: &Path) -> Result<Vec<u8>, String> {
        mod_host::read_source(path).map_err(|error| error.to_string())
    }
    /// Retains validation for every supported frame and packet package format.
    fn validate_source(bytes: &[u8]) -> Result<(), String> {
        mod_host::validate_source(bytes).map_err(|error| format!("{error:#}"))
    }
    /// Keeps signed permission/version comparisons in their native schema owner.
    fn validate_marketplace(
        bytes: &[u8],
        manifest: &launcher_host::marketplace::Manifest,
    ) -> Result<(), String> {
        crate::modding::marketplace::declarations(bytes, manifest).map(drop)
    }
    /// Compares signed capabilities through the canonical grant cap operation.
    fn marketplace_subset(
        old: &launcher_host::marketplace::Manifest,
        next: &launcher_host::marketplace::Manifest,
    ) -> Result<bool, String> {
        let old: mod_host::ModGrants =
            serde_json::from_value(old.grants.clone()).map_err(|e| e.to_string())?;
        let next: mod_host::ModGrants =
            serde_json::from_value(next.grants.clone()).map_err(|e| e.to_string())?;
        Ok(next.is_subset_of(&old))
    }
    /// Publishes a runtime stop request without changing the player's retained consent.
    fn pause_marketplace(
        directory: &Path,
        previous: &Path,
        request: String,
    ) -> Result<Self::Receipt, String> {
        selection::pause_marketplace(directory, previous, request)
    }
    /// Releases a failed migration's fence without overwriting a newer selection.
    fn resume_marketplace(directory: &Path, receipt: &Self::Receipt) -> Result<(), String> {
        selection::resume_marketplace(directory, receipt)
    }
    /// Preserves the player's enabled state, order and choices in one registration write.
    fn replace_marketplace(
        directory: &Path,
        old: Option<&Self::Registered>,
        next: &Path,
        manifest: &launcher_host::marketplace::Manifest,
        request: String,
    ) -> Result<(), String> {
        let ceiling: mod_host::ModGrants =
            serde_json::from_value(manifest.grants.clone()).map_err(|e| e.to_string())?;
        match old {
            Some(old) => selection::replace_marketplace(directory, old, next, &ceiling, request),
            None => Ok(()),
        }
    }
    /// Parses exact download bytes and rejects invalid new permission declarations.
    fn update_metadata(
        bytes: &[u8],
        check_requested: bool,
    ) -> Result<ui::mod_metadata::ModMetadata, String> {
        let declared = mod_host::declarations_snapshot(bytes).map_err(|error| error.to_string())?;
        if check_requested {
            declared
                .requested
                .map_err(|error| format!("invalid requested permissions: {error}"))?;
        }
        Ok(declared.metadata)
    }
    /// Edits the canonical registration while the service owns command ordering and identities.
    fn apply(
        action: Action,
        directory: &Path,
        component: Option<&Path>,
        request: String,
    ) -> Result<(), String> {
        if action == Action::ReloadAll {
            return selection::reload_all(directory, request);
        }
        let component = component.ok_or("That mod is no longer installed.")?;
        match action {
            Action::Enable(_) => selection::select(directory, component, true, request),
            Action::Disable(_) => selection::disable(directory, component, request),
            Action::Reload(_) => selection::reload(directory, component, request),
            Action::MoveUp(_) | Action::MoveDown(_) => selection::move_entry(
                directory,
                component,
                matches!(action, Action::MoveUp(_)),
                request,
            ),
            Action::Permission(_, capability, enabled) => {
                selection::permission(directory, component, capability, enabled, request)
            }
            Action::AllowRequested(_) => selection::allow_requested(directory, component, request),
            Action::GrantAll(_) => selection::grant_all(directory, component, request),
            Action::RevokeAll(_) => selection::revoke_all(directory, component, request),
            _ => Err("Unsupported mod selection action.".into()),
        }
    }
    /// Withdraws retained authority before requesting runtime retirement.
    fn forget(
        directory: &Path,
        component: &Path,
        request: String,
    ) -> Result<Self::Receipt, String> {
        selection::forget(directory, component, request)
    }
    /// Rechecks the exact selection receipt before each deletion.
    fn confirm(receipt: &Self::Receipt, directory: &Path) -> Result<(), String> {
        receipt.confirm(directory)
    }
    /// Uses the same companion identity as the runtime settings writer.
    fn settings_companion(component: &Path) -> PathBuf {
        mod_host::settings_companion(component)
    }
}

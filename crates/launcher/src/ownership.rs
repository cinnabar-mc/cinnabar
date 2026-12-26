//! Whether this install may start: proof that the player owns Minecraft, from any source the
//! platform offers, and the cached pass that keeps account proof usable offline.

use std::{
    fs::File,
    io,
    path::{Path, PathBuf},
};

use serde::{Deserialize, Serialize};

pub mod android;

/// Cinnabar's own Microsoft app registration, set at build time from `CINNABAR_MSA_CLIENT_ID`.
/// Without one the account source is unavailable.
pub const MSA_CLIENT_ID: Option<&str> = match option_env!("CINNABAR_MSA_CLIENT_ID") {
    Some(id) if !id.is_empty() => Some(id),
    _ => None,
};

const _: () = assert!(
    match MSA_CLIENT_ID {
        Some(id) => valid_client_id(id),
        None => true,
    },
    "CINNABAR_MSA_CLIENT_ID must be an application (client) ID GUID"
);

/// Where the failure screen sends a player who doesn't own Minecraft.
pub const GET_MINECRAFT_URL: &str = "https://www.minecraft.net/";

/// How long a successful account check lets the game start without another.
pub const PASS_LIFETIME_SECS: u64 = 30 * 24 * 60 * 60;
/// Two not-owned answers this far apart revoke a pass; one alone may be a service glitch.
pub const REVOKE_AFTER_SECS: u64 = 24 * 60 * 60;
/// How far the clock may step back (time sync, time zones) before it forces a check.
const CLOCK_SLACK_SECS: u64 = 10 * 60;

/// A store whose install on this device proves ownership; best-effort, since an install shows
/// the game is present, not that its license is current.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Store {
    /// Minecraft for Windows from the Microsoft Store or the Xbox app.
    Microsoft,
    /// [`android::PACKAGE`] from Google Play.
    Android,
}

impl Store {
    /// Whether `a` and `b` name the same store, usable in const assertions.
    #[must_use]
    pub const fn same(a: Option<Self>, b: Option<Self>) -> bool {
        matches!(
            (a, b),
            (None, None)
                | (Some(Self::Microsoft), Some(Self::Microsoft))
                | (Some(Self::Android), Some(Self::Android))
        )
    }
}

/// The store install this platform can look for, where the store can vouch for installs on the
/// device. The host's probe must match it, which `launcher_host::ownership` asserts at compile
/// time.
pub const LOCAL_STORE: Option<Store> = if cfg!(windows) {
    Some(Store::Microsoft)
} else if cfg!(target_os = "android") {
    Some(Store::Android)
} else {
    None
};

/// One look at this device's store install, which every gate decision of that check comes from.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct LocalProbe {
    /// Whether the platform's store can vouch for installs here; only a clean answer that it
    /// can't clears this.
    pub store_usable: bool,
    pub install: LocalInstall,
    /// The app that opens "Get Minecraft" first, once the probe found it genuine.
    pub store_app: Option<&'static str>,
}

/// What a probe found of the game's store install.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum LocalInstall {
    Found,
    NotFound,
    /// A read failed before the check could finish.
    Unreadable,
}

impl LocalProbe {
    /// On AtlasOS, only confirmed absence of both packages rules out the Store.
    #[must_use]
    pub const fn windows(
        install: LocalInstall,
        atlas_gaming_services: Option<LocalInstall>,
    ) -> Self {
        use LocalInstall::{NotFound, Unreadable};
        let (store_usable, install) = match (install, atlas_gaming_services) {
            (NotFound, Some(NotFound)) => (false, NotFound),
            (NotFound, Some(Unreadable)) => (true, Unreadable),
            _ => (true, install),
        };
        Self {
            store_usable,
            install,
            store_app: None,
        }
    }

    /// This build's sources on this device, after the probe.
    #[must_use]
    pub const fn sources(self) -> Sources {
        sources(self.store_usable)
    }
}

/// The prefix AtlasOS's playbook writes to Windows' OEM `Model` and `RegisteredOrganization`.
const ATLAS_OS_MARKER: &str = "Atlas Playbook ";

/// Whether a Windows OEM `Model` or `RegisteredOrganization` value marks an AtlasOS install.
#[must_use]
pub fn is_atlas_os_marker(value: &str) -> bool {
    value
        .get(..ATLAS_OS_MARKER.len())
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case(ATLAS_OS_MARKER))
}

/// The proof sources this build offers on this platform.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Sources {
    /// The store install that can prove ownership here.
    pub local_install: Option<Store>,
    /// A Microsoft account signed in through Cinnabar's app.
    pub account: bool,
}

impl Sources {
    /// This build's sources, given the store install the platform can look for.
    #[must_use]
    pub const fn for_build(local_install: Option<Store>) -> Self {
        Self {
            local_install,
            account: MSA_CLIENT_ID.is_some(),
        }
    }

    /// The gate applies only where some proof can pass it.
    #[must_use]
    pub const fn gated(self) -> bool {
        self.local_install.is_some() || self.account
    }

    /// The client ID the account source signs in with, when it is offered.
    #[must_use]
    pub const fn client_id(self) -> Option<&'static str> {
        if self.account { MSA_CLIENT_ID } else { None }
    }

    /// Where "Get Minecraft" sends the player.
    #[must_use]
    pub const fn get_minecraft_url(self) -> &'static str {
        match self.local_install {
            Some(Store::Android) => android::STORE_LISTING,
            Some(Store::Microsoft) | None => GET_MINECRAFT_URL,
        }
    }

    /// These sources without the store install when `store_usable` says the store cannot vouch
    /// for installs on this device, which leaves the gate off where nothing else can pass it.
    #[must_use]
    pub const fn with_store_usable(self, store_usable: bool) -> Self {
        Self {
            local_install: if store_usable {
                self.local_install
            } else {
                None
            },
            ..self
        }
    }
}

/// This build's sources on this device; `store_usable` is the host's probe of whether
/// [`LOCAL_STORE`] can vouch for installs here. iOS starts without the first-run gate, so it
/// offers none yet. Android's game activity can start without its setup activity, as when
/// restored after the process ends, so it offers no account source until it can ask for a
/// sign-in there.
#[must_use]
pub const fn sources(store_usable: bool) -> Sources {
    let platform = if cfg!(target_os = "ios") {
        Sources {
            local_install: None,
            account: false,
        }
    } else if cfg!(target_os = "android") {
        Sources {
            local_install: LOCAL_STORE,
            account: false,
        }
    } else {
        Sources::for_build(LOCAL_STORE)
    };
    platform.with_store_usable(store_usable)
}

/// One account check's answer.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Check {
    Verified,
    /// The service answered and listed no Minecraft entitlement.
    NotOwned,
    /// No license account is stored, or its sign-in was rejected.
    SignInRequired,
    /// Anything else: offline, outages, refusals that say nothing about ownership.
    Unverifiable,
}

/// Whether play may continue after a check.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Verdict {
    Allow,
    Deny(Check),
}

/// The license account's last check results; local evidence, not a signed proof.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct Pass {
    /// Unix seconds of the last check that found Minecraft.
    pub verified_at: u64,
    /// Unix seconds of the first not-owned answer since then.
    #[serde(default)]
    pub not_owned_since: Option<u64>,
    /// The latest local time any check saw, so a clock set back is noticed.
    pub latest_clock: u64,
    /// The license sign-in generation these results belong to.
    #[serde(default)]
    pub sign_in: String,
}

/// Whether `pass` lets a launch at `now` (unix seconds) play now and check in the background.
#[must_use]
pub fn pass_valid(pass: Option<&Pass>, now: u64) -> bool {
    pass.is_some_and(|pass| {
        let clock_back = now.saturating_add(CLOCK_SLACK_SECS) < pass.latest_clock;
        let expired = now < pass.verified_at
            || now - pass.verified_at >= PASS_LIFETIME_SECS
            || now.saturating_sub(pass.latest_clock) > PASS_LIFETIME_SECS;
        !clock_back && !expired
    })
}

/// The pass after `check` of license sign-in `sign_in` at `now`, and whether play may continue.
/// A different known sign-in drops the pass; an empty one is unknown and keeps it. Only a
/// verified check extends a pass.
#[must_use]
pub fn record(
    pass: Option<Pass>,
    check: Check,
    sign_in: &str,
    now: u64,
) -> (Option<Pass>, Verdict) {
    let pass = pass
        .filter(|pass| sign_in.is_empty() || pass.sign_in == sign_in)
        .map(|pass| Pass {
            latest_clock: pass.latest_clock.max(now),
            ..pass
        });
    match (check, pass) {
        // A fresh verification also settles a clock that was set back.
        (Check::Verified, pass) => (
            Some(Pass {
                verified_at: now,
                not_owned_since: None,
                latest_clock: now,
                sign_in: pass.map_or_else(|| sign_in.to_owned(), |pass| pass.sign_in),
            }),
            Verdict::Allow,
        ),
        (Check::NotOwned, Some(pass)) => match pass.not_owned_since {
            Some(since) if now >= since.saturating_add(REVOKE_AFTER_SECS) => {
                (None, Verdict::Deny(Check::NotOwned))
            }
            since => (
                Some(Pass {
                    not_owned_since: Some(since.map_or(now, |since| since.min(now))),
                    ..pass
                }),
                Verdict::Allow,
            ),
        },
        (Check::SignInRequired | Check::Unverifiable, Some(pass)) => {
            let verdict = if pass_valid(Some(&pass), now) {
                Verdict::Allow
            } else {
                Verdict::Deny(check)
            };
            (Some(pass), verdict)
        }
        (check, None) => (None, Verdict::Deny(check)),
    }
}

/// Held for one whole license check, from starting the helper to recording its answer, so checks
/// and [`forget_license`] on this install never interleave.
pub struct CheckLock {
    _file: File,
}

/// Waits until no other license check on this install is running.
pub fn lock_checks(license_cache: &Path) -> io::Result<CheckLock> {
    Ok(CheckLock {
        _file: crate::accounts::lease(&check_lock_path(license_cache)?)?,
    })
}

/// The check lock beside `license_cache`, with its directory created.
fn check_lock_path(license_cache: &Path) -> io::Result<PathBuf> {
    let path = license_cache.with_file_name("ownership.lock");
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    Ok(path)
}

/// Records `check` of license sign-in `sign_in` (empty when unknown) in the pass at `pass_path`;
/// returns whether play may continue and whether the pass was saved. A check whose account was
/// removed saves nothing.
pub fn record_check(
    _lock: &CheckLock,
    license_cache: &Path,
    pass_path: &Path,
    check: Check,
    sign_in: &str,
    now: u64,
) -> (Verdict, io::Result<()>) {
    let (pass, verdict) = record(load_pass(pass_path), check, sign_in, now);
    if !license_cache.is_file() {
        return (verdict, Ok(()));
    }
    (verdict, save_pass(pass_path, pass.as_ref()))
}

/// The saved pass; a missing or unreadable one is none.
#[must_use]
pub fn load_pass(path: &Path) -> Option<Pass> {
    let bytes = crate::accounts::read_optional(path).ok()??;
    serde_json::from_slice(&bytes).ok()
}

/// Saves `pass` privately, or removes the saved one.
pub fn save_pass(path: &Path, pass: Option<&Pass>) -> io::Result<()> {
    match pass {
        Some(pass) => crate::accounts::write_private(
            path,
            &serde_json::to_vec(pass).map_err(io::Error::other)?,
        ),
        None => crate::accounts::remove_optional(path),
    }
}

/// Forgets the license account: its credentials, the files the core keeps beside them, and
/// the pass. Fails with [`io::ErrorKind::WouldBlock`] while a check is running.
pub fn forget_license(license_cache: &Path, pass: &Path) -> io::Result<()> {
    let _lock = crate::accounts::try_lease(&check_lock_path(license_cache)?)?;
    // The pass goes first, so a partial cleanup can never leave a pass without its account.
    save_pass(pass, None)?;
    let directory = license_cache.parent().unwrap_or(Path::new("."));
    let name = license_cache
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default();
    let mut files = Vec::new();
    for entry in std::fs::read_dir(directory)? {
        let file = entry?.file_name().to_string_lossy().into_owned();
        // Lock files stay: other processes may hold them.
        if file.starts_with(&name) && !file.ends_with(".lock") {
            files.push(file);
        }
    }
    // The credentials go last: the account row stays while they exist, so a partial failure can retry.
    files.sort_by_key(|file| *file == name);
    for file in files {
        crate::accounts::remove_optional(&directory.join(file))?;
    }
    Ok(())
}

/// Whether `id` has the GUID shape of an application (client) ID.
const fn valid_client_id(id: &str) -> bool {
    let bytes = id.as_bytes();
    if bytes.len() != 36 {
        return false;
    }
    let mut index = 0;
    while index < bytes.len() {
        let dash = matches!(index, 8 | 13 | 18 | 23);
        let ok = if dash {
            bytes[index] == b'-'
        } else {
            bytes[index].is_ascii_hexdigit()
        };
        if !ok {
            return false;
        }
        index += 1;
    }
    true
}

#[cfg(test)]
mod tests;

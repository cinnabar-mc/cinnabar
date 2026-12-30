//! Persistence of the user namespace's opaque login ID, and Minecraft's when the player shares it.

use std::{
    fs::{self, File, OpenOptions},
    io::{self, Read, Write},
    path::Path,
};

use launcher::install_layout::InstallLayout;
use protocol::ClientRandomId;

const FILE_NAME: &str = "clientId.txt";
const LOCK_FILE_NAME: &str = "clientId.lock";
const MAX_STORED_BYTES: u64 = 64;

/// The client IDs one join may claim. The core chooses, since it decides whether a login has an account.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct LoginClientIds {
    /// Cinnabar's own. Offline logins claim it, because servers key their saves by an ID derived from it.
    pub saved: ClientRandomId,
    /// Minecraft's, for signed-in logins of a player who agreed to share it.
    pub minecraft: Option<ClientRandomId>,
}

/// Starts storage loading on an owned worker; dropping the receiver never waits for disk I/O.
pub fn load_async(
    layout: InstallLayout,
) -> io::Result<std::sync::mpsc::Receiver<io::Result<LoginClientIds>>> {
    let (sender, receiver) = std::sync::mpsc::channel();
    std::thread::Builder::new()
        .name("login-client-id".to_owned())
        .spawn(move || {
            let _ = sender.send(load_for(&layout));
        })?;
    Ok(receiver)
}

/// Whether an earlier join saved an ID under `root`.
pub fn is_saved(root: &Path) -> bool {
    root.join(FILE_NAME).exists()
}

/// Cinnabar's own ID, and that of the Minecraft profile played last when the player shares it.
pub fn load_for(layout: &InstallLayout) -> io::Result<LoginClientIds> {
    Ok(LoginClientIds {
        saved: load(&layout.user_data_root)?,
        minecraft: crate::minecraft_import::last_played_profile(&layout.user_config_root)
            .and_then(|profile| read(&profile.join(FILE_NAME)).ok().flatten()),
    })
}

/// Reuses a nonzero signed ID or, as Minecraft does, saves 64 secure random bits as a bare signed decimal.
pub fn load(root: &Path) -> io::Result<ClientRandomId> {
    load_with_entropy(root, |bytes| {
        getrandom::fill(bytes).map_err(|error| io::Error::other(error.to_string()))
    })
    .map_err(|error| {
        io::Error::new(
            error.kind(),
            format!(
                "login client ID `{}`: {error}",
                root.join(FILE_NAME).display()
            ),
        )
    })
}

/// Initializes missing, zero or corrupt storage; I/O and entropy failures remain errors.
fn load_with_entropy(
    root: &Path,
    mut fill: impl FnMut(&mut [u8; 8]) -> io::Result<()>,
) -> io::Result<ClientRandomId> {
    fs::create_dir_all(root)?;
    let lock = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(root.join(LOCK_FILE_NAME))?;
    lock.lock()?;
    let path = root.join(FILE_NAME);
    if let Some(id) = read(&path)? {
        return Ok(id);
    }
    let id = loop {
        let mut bytes = [0; 8];
        fill(&mut bytes)?;
        if let Some(id) = ClientRandomId::new(i64::from_le_bytes(bytes)) {
            break id;
        }
    };
    let mut temporary = tempfile::NamedTempFile::new_in(root)?;
    write!(temporary, "{}", id.get())?;
    temporary.as_file().sync_all()?;
    temporary.persist(&path).map_err(|error| error.error)?;
    Ok(id)
}

/// Reads the format Minecraft and Cinnabar share; a missing, zero or corrupt file has no ID.
fn read(path: &Path) -> io::Result<Option<ClientRandomId>> {
    let file = match File::open(path) {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    };
    let mut bytes = Vec::new();
    file.take(MAX_STORED_BYTES + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > MAX_STORED_BYTES {
        return Ok(None);
    }
    Ok(std::str::from_utf8(&bytes)
        .ok()
        .and_then(|text| text.trim().parse().ok())
        .and_then(ClientRandomId::new))
}

#[cfg(test)]
mod tests {
    use super::*;
    use launcher::install_layout::{InstallEnvironment, InstallLayout, Platform};

    /// Resolves a fresh launcher owner with the same user storage namespace.
    fn layout(root: &Path) -> InstallLayout {
        let platform = if cfg!(target_os = "windows") {
            Platform::Windows
        } else if cfg!(target_os = "macos") {
            Platform::MacOs
        } else {
            Platform::Linux
        };
        InstallLayout::resolve(
            platform,
            &InstallEnvironment {
                executable: root.join("target/debug/cinnabar"),
                user_root: Some(root.to_owned()),
                home: None,
                local_app_data: None,
                xdg_config_home: None,
                xdg_data_home: None,
                xdg_runtime_dir: None,
            },
        )
        .unwrap()
    }

    /// Returns deterministic entropy with exactly the supplied signed bits.
    fn entropy(value: i64) -> impl FnMut(&mut [u8; 8]) -> io::Result<()> {
        move |bytes| {
            *bytes = value.to_le_bytes();
            Ok(())
        }
    }

    #[test]
    fn storage_survives_joins_and_reopened_launcher_owners() {
        let directory = tempfile::tempdir().unwrap();
        let first = layout(directory.path());
        assert!(!is_saved(&first.user_data_root));
        let id = load(&first.user_data_root).unwrap();
        assert!(is_saved(&first.user_data_root));
        assert_eq!(load(&first.user_data_root).unwrap(), id);
        assert_eq!(load(&layout(directory.path()).user_data_root).unwrap(), id);
        assert_ne!(id.get(), 0);
    }

    #[test]
    fn independent_user_roots_keep_their_own_ids() {
        let directory = tempfile::tempdir().unwrap();
        let a = directory.path().join("a");
        let b = directory.path().join("b");
        assert_eq!(load_with_entropy(&a, entropy(-11)).unwrap().get(), -11);
        assert_eq!(load_with_entropy(&b, entropy(22)).unwrap().get(), 22);
        assert_eq!(load_with_entropy(&a, entropy(33)).unwrap().get(), -11);
        assert_eq!(load_with_entropy(&b, entropy(33)).unwrap().get(), 22);
    }

    #[test]
    fn high_bit_entropy_and_signed_endpoints_persist_without_masking() {
        let directory = tempfile::tempdir().unwrap();
        for value in [i64::MIN, i64::MAX, -1, 1] {
            let root = directory.path().join(value.to_string());
            let id = load_with_entropy(&root, entropy(value)).unwrap();
            assert_eq!(id.get(), value);
            assert_eq!(
                load_with_entropy(&root, |_| panic!("stored ID needs no entropy")).unwrap(),
                id
            );
            assert_eq!(
                fs::read_to_string(root.join(FILE_NAME)).unwrap(),
                value.to_string()
            );
        }
    }

    #[test]
    fn corrupt_and_zero_storage_are_replaced_and_random_zero_is_retried() {
        let directory = tempfile::tempdir().unwrap();
        for stored in [
            "0",
            "garbage",
            "-4tail",
            "9223372036854775808",
            "",
            &"1".repeat(65),
        ] {
            fs::write(directory.path().join(FILE_NAME), stored).unwrap();
            let mut values = [0_i64, -19].into_iter();
            let id = load_with_entropy(directory.path(), |bytes| {
                *bytes = values.next().expect("only zero is retried").to_le_bytes();
                Ok(())
            })
            .unwrap();
            assert_eq!(id.get(), -19);
            assert_eq!(load(directory.path()).unwrap(), id);
        }
    }

    #[test]
    fn initialization_excludes_other_storage_owners_and_reuses_the_winner() {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path();
        // An independent owner must not be able to initialize while entropy is acquired.
        let competing = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(root.join(LOCK_FILE_NAME))
            .unwrap();
        let first = load_with_entropy(root, |bytes| {
            assert!(matches!(
                competing.try_lock(),
                Err(std::fs::TryLockError::WouldBlock)
            ));
            *bytes = i64::MIN.to_le_bytes();
            Ok(())
        })
        .unwrap();
        competing
            .try_lock()
            .expect("initialization releases the lock");
        competing.unlock().unwrap();
        let second =
            load_with_entropy(root, |_| panic!("another owner reuses the winner")).unwrap();
        assert_eq!(first, second);
        assert_eq!(second.get(), i64::MIN);
    }

    #[test]
    fn unreadable_storage_entropy_and_write_failures_return_errors() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join(FILE_NAME);
        fs::create_dir(&path).unwrap();
        assert!(load_with_entropy(directory.path(), entropy(7)).is_err());
        fs::remove_dir(&path).unwrap();
        assert!(
            load_with_entropy(directory.path(), |_| Err(io::Error::other(
                "entropy unavailable"
            )))
            .is_err()
        );
        assert!(!path.exists());
        fs::write(&path, "0").unwrap();
        let result = load_with_entropy(directory.path(), |bytes| {
            // Force the actual atomic replacement to fail after a successful storage read.
            fs::remove_file(&path)?;
            fs::create_dir(&path)?;
            *bytes = (-7_i64).to_le_bytes();
            Ok(())
        });
        assert!(result.is_err());
        let blocked_root = directory.path().join("not-a-directory");
        fs::write(&blocked_root, "file").unwrap();
        assert!(load_with_entropy(&blocked_root, entropy(7)).is_err());
    }
}

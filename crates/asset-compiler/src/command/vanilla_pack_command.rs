//! `assetc vanilla-pack`: the development path to the bounded unpack first-run setup uses.

use std::{error::Error, fs, io::Write, path::Path};

use assets::{
    VanillaSource,
    carriers::preparation::Monitor,
    java_font,
    vanilla_pack::{self, UnpackLimits, sha256_file},
};

/// Fetches, verifies and unpacks the pinned pack; `workspace` is the directory the manifest's
/// `.local/assets` paths resolve against. Returns where the pack is.
pub(crate) fn acquire(
    manifest: &Path,
    workspace: &Path,
    accept_eula: bool,
    monitor: &dyn Monitor,
) -> Result<String, Box<dyn Error>> {
    if !accept_eula {
        return Err(
            "refusing to fetch Mojang assets without the explicit --accept-eula flag".into(),
        );
    }
    let source = VanillaSource::read(manifest)?;
    let paths = source.local_paths(workspace)?;
    if paths.check_cache()? {
        paths.reclaim_stale_staging();
        return Ok(format!(
            "Vanilla source is already available: {}",
            paths.cache.display()
        ));
    }
    let expected = source.sha256.to_ascii_lowercase();
    if paths.archive.is_file() && sha256_file(&paths.archive)? == expected {
        monitor.note(&format!(
            "Using verified archive: {}",
            paths.archive.display()
        ));
    } else {
        if !source.url.starts_with("https://") {
            return Err(format!("sample pack URL is not HTTPS: {}", source.url).into());
        }
        if let Some(parent) = paths.archive.parent() {
            fs::create_dir_all(parent)?;
        }
        monitor.note(&format!("Downloading {}", source.url));
        download(
            &source.url,
            &mut fs::File::create(&paths.partial)?,
            None,
            monitor,
        )?;
        let actual = sha256_file(&paths.partial)?;
        if actual != expected {
            let _ = fs::remove_file(&paths.partial);
            return Err(format!("SHA-256 mismatch: expected {expected}, got {actual}").into());
        }
        fs::rename(&paths.partial, &paths.archive)?;
    }
    vanilla_pack::unpack(&paths, &UnpackLimits::PINNED, &|| false)?;
    Ok(format!("Vanilla source ready: {}", paths.cache.display()))
}

/// Fetches the optional Java font. An anonymous temporary file releases the JAR on success, error
/// or process exit.
pub(crate) fn acquire_java_font(
    source: &java_font::Source,
    monitor: &dyn Monitor,
) -> Result<java_font::Files, Box<dyn Error>> {
    let mut file = tempfile::tempfile_in(source.staging_root()?)?;
    download(
        source.url(),
        &mut file,
        Some(java_font::ARCHIVE_LIMIT),
        monitor,
    )?;
    source.install(file)?;
    Ok(source.cached()?)
}

/// Streams an HTTPS download until `monitor` cancels it, optionally bounding a disposable client
/// archive.
fn download(
    url: &str,
    file: &mut fs::File,
    limit: Option<u64>,
    monitor: &dyn Monitor,
) -> Result<(), Box<dyn Error>> {
    let client = reqwest::Client::builder()
        .https_only(true)
        .connect_timeout(vanilla_pack::CONNECT_TIMEOUT)
        .read_timeout(vanilla_pack::READ_TIMEOUT)
        .build()?;
    stream(&client, url, file, limit, monitor)
}

/// [`download`] through `client`, ending soon after a cancellation even while the network stalls.
fn stream(
    client: &reqwest::Client,
    url: &str,
    file: &mut fs::File,
    limit: Option<u64>,
    monitor: &dyn Monitor,
) -> Result<(), Box<dyn Error>> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    let cancelled = async {
        while !monitor.cancelled() {
            tokio::time::sleep(vanilla_pack::CANCEL_POLL).await;
        }
    };
    let transfer = async {
        let mut response = client.get(url).send().await?.error_for_status()?;
        let mut remaining = limit.unwrap_or(u64::MAX);
        while let Some(chunk) = response.chunk().await? {
            remaining = remaining
                .checked_sub(chunk.len() as u64)
                .ok_or("download is too large")?;
            file.write_all(&chunk)?;
        }
        file.sync_all()?;
        Ok::<(), Box<dyn Error>>(())
    };
    let result = runtime.block_on(async {
        tokio::select! {
            biased;
            () = cancelled => Err("the download was cancelled".into()),
            result = transfer => result,
        }
    });
    // Dropping the runtime would wait for a stalled name lookup.
    runtime.shutdown_background();
    result
}

#[cfg(test)]
mod tests {
    use std::{
        net::TcpListener,
        sync::atomic::{AtomicBool, Ordering},
        thread,
        time::{Duration, SystemTime},
    };

    use super::*;

    struct Cancel(AtomicBool);

    impl Monitor for Cancel {
        fn cancelled(&self) -> bool {
            self.0.load(Ordering::Relaxed)
        }
    }

    /// The font download runs inside setup, whose Cancel must not wait for the read timeout.
    #[test]
    fn cancelling_ends_a_download_the_server_never_answers() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/client.jar", listener.local_addr().unwrap());
        let cancel = Cancel(AtomicBool::new(false));
        let error = thread::scope(|scope| {
            let run = scope.spawn(|| {
                let client = reqwest::Client::builder()
                    .read_timeout(vanilla_pack::READ_TIMEOUT)
                    .build()
                    .unwrap();
                let mut file = tempfile::tempfile().unwrap();
                stream(&client, &url, &mut file, None, &cancel)
                    .unwrap_err()
                    .to_string()
            });
            // Held open and never answered, so only the cancellation can end the request.
            let _connection = listener.accept().unwrap();
            cancel.0.store(true, Ordering::Relaxed);
            run.join().unwrap()
        });
        assert_eq!(error, "the download was cancelled");
    }

    /// Backdates a directory's modification time; Windows opens directories only with backup
    /// semantics.
    fn backdate(dir: &Path, age: Duration) {
        let mut options = fs::File::options();
        options.read(true);
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            options.write(true).custom_flags(FILE_FLAG_BACKUP_SEMANTICS);
        }
        options
            .open(dir)
            .unwrap()
            .set_modified(SystemTime::now() - age)
            .unwrap();
    }

    #[cfg(windows)]
    const FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x0200_0000;

    #[test]
    fn a_cached_pack_still_reclaims_abandoned_staging() {
        let workspace = tempfile::tempdir().unwrap();
        let manifest = workspace.path().join("vanilla-source.json");
        fs::write(&manifest, assets::VANILLA_SOURCE_MANIFEST).unwrap();
        let paths = VanillaSource::read(&manifest)
            .unwrap()
            .local_paths(workspace.path())
            .unwrap();
        fs::create_dir_all(paths.cache.join("resource_pack")).unwrap();
        fs::create_dir_all(paths.cache.join(vanilla_pack::BEHAVIOR_BLOCKS_DIR)).unwrap();
        fs::write(paths.cache.join("resource_pack/blocks.json"), b"{}").unwrap();
        let name = paths.cache.file_name().unwrap().to_str().unwrap();
        let stale = paths.cache.with_file_name(format!("{name}.extracting-1-1"));
        fs::create_dir(&stale).unwrap();
        fs::write(stale.join("leftover.bin"), b"x").unwrap();
        backdate(&stale, Duration::from_secs(3 * 24 * 60 * 60));

        acquire(&manifest, workspace.path(), true, &()).unwrap();
        assert!(!stale.exists());
        assert!(paths.is_unpacked());
    }

    #[test]
    fn an_incomplete_cache_names_the_directory_to_move_aside() {
        let workspace = tempfile::tempdir().unwrap();
        let manifest = workspace.path().join("vanilla-source.json");
        fs::write(&manifest, assets::VANILLA_SOURCE_MANIFEST).unwrap();
        let paths = VanillaSource::read(&manifest)
            .unwrap()
            .local_paths(workspace.path())
            .unwrap();
        fs::create_dir_all(paths.cache.join("resource_pack")).unwrap();
        fs::write(paths.cache.join("resource_pack/blocks.json"), b"{}").unwrap();

        let error = acquire(&manifest, workspace.path(), true, &())
            .unwrap_err()
            .to_string();
        assert!(error.contains(vanilla_pack::BEHAVIOR_BLOCKS_DIR), "{error}");
        assert!(
            error.contains(&paths.cache.display().to_string()),
            "{error}"
        );
        assert!(error.contains("move this directory aside"), "{error}");
    }
}

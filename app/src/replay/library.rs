//! Lists saved clips in the menu and opens each in its own offline viewer process.

use super::{EXTENSION, clip::Clip, record::SaveRequest};
use crate::runtime::world::ClientWorld;
use bevy::prelude::{App, Res, ResMut, Resource, Update};
use client_shell::menu::MenuRuntime;
use launcher::{
    menu::{MenuScreen, file_size},
    replays::{Action, ClipCard, Library, clock, saved_label},
};
use launcher_host::lifecycle::children::{self, Spawned};
use render_scene::shaderpack::ShaderPackRequest;
use std::{
    io,
    path::{Path, PathBuf},
    process::Command,
    thread::JoinHandle,
    time::SystemTime,
};

/// The viewer runs as a second process, which phones do not allow.
const AVAILABLE: bool = cfg!(any(
    target_os = "linux",
    target_os = "macos",
    target_os = "windows"
));

#[derive(Resource)]
struct ReplayLibrary {
    directory: PathBuf,
    world_assets: PathBuf,
    /// The listed clips' files, in the menu's order.
    paths: Vec<PathBuf>,
    shown: bool,
    work: Option<JoinHandle<Listing>>,
    viewers: Vec<Spawned>,
}

struct Listing {
    clips: Vec<(PathBuf, ClipCard)>,
    message: Option<String>,
}

pub(super) fn install(app: &mut App, directory: PathBuf, world_assets: PathBuf) {
    app.insert_resource(ReplayLibrary {
        directory,
        world_assets,
        paths: Vec::new(),
        shown: false,
        work: None,
        viewers: Vec::new(),
    })
    .add_systems(Update, drive);
}

fn drive(
    mut library: ResMut<ReplayLibrary>,
    mut menu: ResMut<MenuRuntime>,
    mut save: ResMut<SaveRequest>,
    world: Res<ClientWorld>,
    shader: Option<Res<ShaderPackRequest>>,
) {
    let library = &mut *library;
    if menu.replay_library().available != AVAILABLE {
        menu.publish_replays(Library {
            available: AVAILABLE,
            ..Library::default()
        });
    }
    let carrier = world.runtime_assets.carrier_identity();
    let mut message = library.closed_viewer();
    let mut delete = None;
    if library.work.is_none() && menu.has_replay_requests() {
        for action in menu.take_replay_requests() {
            match action {
                Action::SaveRecent => save.0 = true,
                Action::Open(index) => {
                    let pack = shader.as_ref().and_then(|shader| shader.pack.as_deref());
                    message = library.open(index, pack);
                }
                Action::ConfirmDelete(index) => delete = library.paths.get(index).cloned(),
                Action::Delete(_) | Action::Editor(_) => {}
            }
        }
    }
    let shown = menu.scene() == Some(MenuScreen::Replays);
    let entered = shown && !library.shown;
    if library.work.is_none() {
        library.shown = shown;
        if entered || delete.is_some() {
            library.list(delete, carrier);
            let listed = menu.replay_library().clone();
            menu.publish_replays(Library {
                loading: true,
                message: None,
                ..listed
            });
        }
    }
    if let Some(work) = library.work.take_if(|work| work.is_finished()) {
        let listing = work.join().unwrap_or_else(|_| Listing {
            clips: Vec::new(),
            message: Some("Saved replays could not be listed.".into()),
        });
        let (paths, clips): (_, Vec<_>) = listing.clips.into_iter().unzip();
        library.paths = paths;
        menu.publish_replays(Library {
            available: AVAILABLE,
            clips: clips.into(),
            loading: false,
            message: listing.message,
        });
    }
    if message.is_some() {
        let listed = menu.replay_library().clone();
        menu.publish_replays(Library { message, ..listed });
    }
}

impl ReplayLibrary {
    /// Deletes a clip if asked, then lists the rest; neither runs on a frame.
    fn list(&mut self, delete: Option<PathBuf>, carrier: Option<[u8; 32]>) {
        let directory = self.directory.clone();
        match std::thread::Builder::new()
            .name("replay-library".to_owned())
            .spawn(move || {
                let deleted = delete.map_or(Ok(()), std::fs::remove_file);
                let listed = list(&directory, carrier, SystemTime::now());
                let message = deleted
                    .err()
                    .map(|error| format!("The replay could not be deleted: {error}"))
                    .or_else(|| {
                        let error = listed.as_ref().err()?;
                        Some(format!("Saved replays could not be listed: {error}"))
                    });
                Listing {
                    clips: listed.unwrap_or_default(),
                    message,
                }
            }) {
            Ok(work) => self.work = Some(work),
            Err(error) => bevy::log::warn!("Could not start the replay library: {error}"),
        }
    }

    /// Starts the viewer; returns what to tell the player if it cannot.
    fn open(&mut self, index: usize, shader_pack: Option<&Path>) -> Option<String> {
        let path = self.paths.get(index)?;
        let spawned = std::env::current_exe().and_then(|program| {
            let mut command = Command::new(program);
            command
                .arg("--assets")
                .arg(&self.world_assets)
                .arg("--replay")
                .arg(path);
            if let Some(pack) = shader_pack {
                command.arg("--shader-pack").arg(pack);
            }
            children::spawn_outliving(&mut command)
        });
        match spawned {
            Ok(viewer) => {
                self.viewers.push(viewer);
                None
            }
            Err(error) => Some(format!("The replay viewer could not start: {error}")),
        }
    }

    /// Reaps finished viewers; returns a message when one failed.
    fn closed_viewer(&mut self) -> Option<String> {
        let mut failed = false;
        self.viewers.retain(|viewer| match viewer.try_wait() {
            Ok(None) => true,
            Ok(Some(status)) => {
                failed |= !status.success();
                false
            }
            Err(_) => false,
        });
        failed.then(|| "The replay viewer closed after an error. See the log for details.".into())
    }
}

/// The readable clips in `directory`, newest first; a missing directory holds none.
fn list(
    directory: &Path,
    carrier: Option<[u8; 32]>,
    now: SystemTime,
) -> io::Result<Vec<(PathBuf, ClipCard)>> {
    let entries = match std::fs::read_dir(directory) {
        Ok(entries) => entries,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(error),
    };
    let unix = |time: SystemTime| {
        time.duration_since(SystemTime::UNIX_EPOCH)
            .map_or(0, |since| since.as_secs() as i64)
    };
    let mut clips = Vec::new();
    for entry in entries {
        let path = entry?.path();
        if path
            .extension()
            .is_none_or(|extension| extension != EXTENSION)
        {
            continue;
        }
        let read = path.metadata().and_then(|file| {
            let clip = Clip::peek(&path)?;
            Ok((file.modified()?, file.len(), clip))
        });
        let (saved, size, clip) = match read {
            Ok(read) => read,
            Err(error) => {
                bevy::log::warn!("Skipped the replay {}: {error}", path.display());
                continue;
            }
        };
        let mut caption = format!("{} · {}", clock(clip.duration()), file_size(size));
        if carrier.is_some_and(|carrier| carrier != clip.carrier) {
            caption.push_str(" · Recorded with another game version");
        }
        let title = saved_label(unix(saved), unix(now));
        clips.push((saved, path, ClipCard { title, caption }));
    }
    clips.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
    Ok(clips
        .into_iter()
        .map(|(_, path, card)| (path, card))
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;
    use world::{BLOCKS_PER_SUB_CHUNK, SubChunkKey};

    fn save(directory: &Path, carrier: [u8; 32], seconds: u64, saved: SystemTime) -> PathBuf {
        let clip = Clip {
            carrier,
            sky_ticks: 0,
            weather: [0.0; 2],
            samples: [0, seconds * 1000]
                .map(|millis| super::super::tests::sample(millis, 0.0))
                .into(),
            sections: [(
                SubChunkKey::new(0, 0, 0, 0),
                vec![[0; BLOCKS_PER_SUB_CHUNK]].into_boxed_slice(),
            )]
            .into(),
        };
        let path = clip.save(directory).unwrap();
        std::fs::File::options()
            .write(true)
            .open(&path)
            .unwrap()
            .set_modified(saved)
            .unwrap();
        path
    }

    #[test]
    fn clips_list_newest_first_with_their_length_and_skip_other_files() {
        let directory = tempfile::tempdir().unwrap();
        let now = SystemTime::UNIX_EPOCH + Duration::from_secs(2_000_000);
        let older = save(
            directory.path(),
            [1; 32],
            12,
            now - Duration::from_secs(7_200),
        );
        let newer = save(directory.path(), [2; 32], 30, now - Duration::from_secs(60));
        std::fs::write(directory.path().join("replay-x.mp4"), b"video").unwrap();
        std::fs::write(
            directory.path().join("torn").with_extension(EXTENSION),
            b"x",
        )
        .unwrap();

        let clips = list(directory.path(), Some([2; 32]), now).unwrap();
        let paths: Vec<_> = clips.iter().map(|(path, _)| path.clone()).collect();
        assert_eq!(paths, [newer, older]);
        assert_eq!(clips[0].1.title, "1 minute ago");
        assert!(clips[0].1.caption.starts_with("0:30.0 · "));
        assert_eq!(clips[1].1.title, "2 hours ago");
        assert!(clips[1].1.caption.ends_with("another game version"));
        assert!(!clips[0].1.caption.ends_with("another game version"));
    }

    #[test]
    fn a_library_that_was_never_saved_to_is_empty() {
        let directory = tempfile::tempdir().unwrap();
        let clips = list(&directory.path().join("missing"), None, SystemTime::now()).unwrap();
        assert!(clips.is_empty());
    }
}

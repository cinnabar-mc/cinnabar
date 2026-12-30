//! Directory-anchored creates and appends: every step starts from an open directory, so a
//! replaced or linked entry can never redirect a write.

use std::{
    ffi::{OsStr, OsString},
    fs::File,
    io,
    path::{Component, Path},
};

/// An open directory that files and directories are created in.
pub(crate) struct OutputDirectory {
    #[cfg(unix)]
    file: File,
    /// This directory and each one entered before it, which Windows keeps in place while open.
    #[cfg(windows)]
    _entered: Vec<File>,
    #[cfg(windows)]
    path: std::path::PathBuf,
}

/// The error for an entry that is a link or of another kind.
fn blocked() -> io::Error {
    io::Error::other("the path is blocked by a link or another kind of file")
}

impl OutputDirectory {
    /// Opens an existing directory, resolving links in the host's own path to it.
    pub(crate) fn open(path: &Path) -> io::Result<Self> {
        let path = path.canonicalize()?;
        #[cfg(unix)]
        return Ok(Self {
            file: rustix::fs::open(
                &path,
                rustix::fs::OFlags::RDONLY
                    | rustix::fs::OFlags::DIRECTORY
                    | rustix::fs::OFlags::NOFOLLOW
                    | rustix::fs::OFlags::CLOEXEC,
                rustix::fs::Mode::empty(),
            )?
            .into(),
        });
        #[cfg(windows)]
        return Ok(Self {
            _entered: vec![super::open_windows(&path, true)?],
            path,
        });
    }

    /// Enters each directory of `relative`, creating missing ones when `create` is set.
    /// Returns the last one and whether it is new.
    pub(crate) fn enter_all(mut self, relative: &Path, create: bool) -> io::Result<(Self, bool)> {
        let mut created = false;
        for component in relative.components() {
            let Component::Normal(name) = component else {
                return Err(blocked());
            };
            (self, created) = self.enter(name, create)?;
        }
        Ok((self, created))
    }

    /// Enters `relative`, creating missing directories. A new last directory is filled with
    /// `fill`, which leaves it missing on failure so trying again starts over. Returns the
    /// directory and whether it is new.
    pub(crate) fn enter_or_fill(
        self,
        relative: &Path,
        fill: impl FnOnce(&Self) -> io::Result<()>,
    ) -> io::Result<(Self, bool)> {
        let (Some(parent), Some(name)) = (relative.parent(), relative.file_name()) else {
            return Err(blocked());
        };
        let (parent, _) = self.enter_all(parent, true)?;
        let (directory, created) = parent.try_clone()?.enter(name, true)?;
        if created && let Err(error) = fill(&directory) {
            drop(directory);
            let _ = parent.remove_directory(name);
            return Err(error);
        }
        Ok((directory, created))
    }

    fn try_clone(&self) -> io::Result<Self> {
        Ok(Self {
            #[cfg(unix)]
            file: self.file.try_clone()?,
            #[cfg(windows)]
            _entered: self
                ._entered
                .iter()
                .map(File::try_clone)
                .collect::<io::Result<_>>()?,
            #[cfg(windows)]
            path: self.path.clone(),
        })
    }

    #[cfg(unix)]
    fn enter(self, name: &OsStr, create: bool) -> io::Result<(Self, bool)> {
        use rustix::{
            fs::{Mode, OFlags, mkdirat, openat},
            io::Errno,
        };
        let open = || {
            let flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
            openat(&self.file, name, flags, Mode::empty())
        };
        let (opened, created) = match open() {
            Err(Errno::NOENT) if create => {
                let created = match mkdirat(&self.file, name, Mode::from_raw_mode(0o777)) {
                    Err(Errno::EXIST) => false,
                    created => created.map(|()| true)?,
                };
                (open(), created)
            }
            opened => (opened, false),
        };
        if created && opened.is_err() {
            let _ = self.remove_directory(name);
        }
        match opened {
            Ok(file) => Ok((Self { file: file.into() }, created)),
            Err(Errno::NOTDIR | Errno::LOOP) => Err(blocked()),
            Err(error) => Err(error.into()),
        }
    }

    #[cfg(windows)]
    fn enter(mut self, name: &OsStr, create: bool) -> io::Result<(Self, bool)> {
        let path = self.path.join(name);
        let (opened, created) = match super::open_windows(&path, true) {
            Err(error) if create && error.kind() == io::ErrorKind::NotFound => {
                let created = match std::fs::create_dir(&path) {
                    Err(error) if error.kind() == io::ErrorKind::AlreadyExists => false,
                    created => created.map(|()| true)?,
                };
                (super::open_windows(&path, true), created)
            }
            opened => (opened, false),
        };
        if created && opened.is_err() {
            let _ = self.remove_directory(name);
        }
        self.path = path;
        self._entered.push(opened?);
        Ok((self, created))
    }

    /// Free bytes the player may use on the disk holding this directory.
    pub(crate) fn available_bytes(&self) -> io::Result<u64> {
        #[cfg(unix)]
        {
            let disk = rustix::fs::fstatvfs(&self.file)?;
            Ok(disk.f_bavail.saturating_mul(disk.f_frsize))
        }
        #[cfg(windows)]
        {
            use std::ptr::null_mut;
            use windows_sys::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;
            // Joining nothing ends the path with a separator, which network paths need.
            let path = self.wide("".as_ref());
            let mut available = 0_u64;
            // SAFETY: the path ends with a zero, and both buffers outlive the call.
            let read = unsafe {
                GetDiskFreeSpaceExW(path.as_ptr(), &mut available, null_mut(), null_mut())
            };
            if read == 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(available)
        }
    }

    /// The zero-terminated path of `name` in this directory.
    #[cfg(windows)]
    fn wide(&self, name: &OsStr) -> Vec<u16> {
        use std::os::windows::ffi::OsStrExt;
        let path = self.path.join(name);
        path.as_os_str().encode_wide().chain([0]).collect()
    }

    /// Whether `name` is a regular file, not following links.
    pub(crate) fn has_file(&self, name: &OsStr) -> bool {
        #[cfg(unix)]
        return rustix::fs::statat(&self.file, name, rustix::fs::AtFlags::SYMLINK_NOFOLLOW)
            .is_ok_and(|stat| rustix::fs::FileType::from_raw_mode(stat.st_mode).is_file());
        #[cfg(windows)]
        return std::fs::symlink_metadata(self.path.join(name))
            .is_ok_and(|metadata| metadata.is_file());
    }

    /// Removes the directory `name` if it is empty.
    fn remove_directory(&self, name: &OsStr) -> io::Result<()> {
        #[cfg(unix)]
        return Ok(rustix::fs::unlinkat(
            &self.file,
            name,
            rustix::fs::AtFlags::REMOVEDIR,
        )?);
        #[cfg(windows)]
        return std::fs::remove_dir(self.path.join(name));
    }

    fn remove_file(&self, name: &OsStr) -> io::Result<()> {
        #[cfg(unix)]
        return Ok(rustix::fs::unlinkat(
            &self.file,
            name,
            rustix::fs::AtFlags::empty(),
        )?);
        #[cfg(windows)]
        return std::fs::remove_file(self.path.join(name));
    }

    /// Whether any entry, including a link, has this name.
    fn has_entry(&self, name: &OsStr) -> bool {
        #[cfg(unix)]
        return rustix::fs::statat(&self.file, name, rustix::fs::AtFlags::SYMLINK_NOFOLLOW).is_ok();
        #[cfg(windows)]
        return std::fs::symlink_metadata(self.path.join(name)).is_ok();
    }

    /// Creates `name` with what `write` writes; false when any entry already has that name.
    /// The file is built under a hidden name no mod can use and appears only once whole, so
    /// a failure never leaves part of it or removes another file.
    pub(crate) fn create_whole(
        &self,
        name: &OsStr,
        write: impl FnOnce(&mut File) -> io::Result<()>,
    ) -> io::Result<bool> {
        if self.has_entry(name) {
            return Ok(false);
        }
        let (part, mut file) = self.create_part()?;
        let written = write(&mut file);
        drop(file);
        match written.and_then(|()| self.publish(&part, name)) {
            Ok(()) => Ok(true),
            Err(error) => {
                let _ = self.remove_file(&part);
                if error.kind() == io::ErrorKind::AlreadyExists && self.has_entry(name) {
                    Ok(false)
                } else {
                    Err(error)
                }
            }
        }
    }

    /// Creates a hidden file under a name nothing else uses, even another client's or one
    /// left by a crash.
    fn create_part(&self) -> io::Result<(OsString, File)> {
        let mut attempt = 0_u64;
        loop {
            let part = OsString::from(format!(
                ".cinnabar-mod-part-{}-{attempt}",
                std::process::id()
            ));
            match self.open_file(&part, true) {
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => attempt += 1,
                opened => return opened.map(|file| (part, file)),
            }
        }
    }

    /// Renames `part` to `name` without ever replacing an entry. Filesystems that cannot
    /// rename that way give the file its name as a second link first.
    #[cfg(unix)]
    fn publish(&self, part: &OsStr, name: &OsStr) -> io::Result<()> {
        use rustix::{
            fs::{AtFlags, RenameFlags, linkat, renameat_with},
            io::Errno,
        };
        let directory = &self.file;
        match renameat_with(directory, part, directory, name, RenameFlags::NOREPLACE) {
            Err(Errno::INVAL | Errno::NOSYS | Errno::NOTSUP) => {
                linkat(directory, part, directory, name, AtFlags::empty())?;
                self.remove_file(part)
            }
            renamed => Ok(renamed?),
        }
    }

    /// Renames `part` to `name` without ever replacing an entry.
    #[cfg(windows)]
    fn publish(&self, part: &OsStr, name: &OsStr) -> io::Result<()> {
        use windows_sys::Win32::Storage::FileSystem::MoveFileExW;
        let (part, name) = (self.wide(part), self.wide(name));
        // SAFETY: both paths end with a zero and outlive the call.
        if unsafe { MoveFileExW(part.as_ptr(), name.as_ptr(), 0) } == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }

    /// Opens `name` for appending, creating it when missing. An existing entry must be a
    /// regular file with no other name.
    pub(crate) fn append(&self, name: &OsStr) -> io::Result<File> {
        let file = self.open_file(name, false)?;
        if !file.metadata()?.is_file() || links(&file)? != 1 {
            return Err(blocked());
        }
        Ok(file)
    }

    #[cfg(unix)]
    fn open_file(&self, name: &OsStr, new: bool) -> io::Result<File> {
        use rustix::{
            fs::{Mode, OFlags, openat},
            io::Errno,
        };
        let flags = OFlags::WRONLY
            | OFlags::CREATE
            | OFlags::NOFOLLOW
            | OFlags::NONBLOCK
            | OFlags::CLOEXEC
            | if new { OFlags::EXCL } else { OFlags::APPEND };
        match openat(&self.file, name, flags, Mode::from_raw_mode(0o666)) {
            Ok(file) => Ok(file.into()),
            Err(Errno::LOOP | Errno::ISDIR | Errno::NXIO) => Err(blocked()),
            Err(error) => Err(error.into()),
        }
    }

    #[cfg(windows)]
    fn open_file(&self, name: &OsStr, new: bool) -> io::Result<File> {
        use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
        use windows_sys::Win32::Storage::FileSystem::{
            FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_OPEN_REPARSE_POINT,
        };
        let mut options = std::fs::OpenOptions::new();
        options.custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);
        if new {
            options.write(true).create_new(true);
        } else {
            options.append(true).create(true);
        }
        let file = options.open(self.path.join(name))?;
        if file.metadata()?.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return Err(blocked());
        }
        Ok(file)
    }
}

/// How many names an open file has.
#[cfg(unix)]
pub(super) fn links(file: &File) -> io::Result<u64> {
    use std::os::unix::fs::MetadataExt;
    Ok(file.metadata()?.nlink())
}

/// How many names an open file has.
#[cfg(windows)]
pub(super) fn links(file: &File) -> io::Result<u64> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Storage::FileSystem::{
        BY_HANDLE_FILE_INFORMATION, GetFileInformationByHandle,
    };
    let mut information = BY_HANDLE_FILE_INFORMATION::default();
    // SAFETY: the file owns a live handle and the buffer outlives the call.
    if unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut information) } == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(information.nNumberOfLinks.into())
}

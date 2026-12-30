//! NTFS directory listings can retain the old length of a file resized through another hard
//! link. Query the current length relative to the directory without opening each file.

use std::{
    ffi::c_void,
    fs::{DirEntry, File},
    os::windows::{ffi::OsStrExt, fs::OpenOptionsExt, io::AsRawHandle},
    path::Path,
};
use windows_sys::{
    Wdk::{
        Foundation::OBJECT_ATTRIBUTES,
        Storage::FileSystem::{FILE_INFORMATION_CLASS, FILE_STAT_INFORMATION, FileStatInformation},
    },
    Win32::{
        Foundation::{NTSTATUS, OBJ_DONT_REPARSE, STATUS_SUCCESS, UNICODE_STRING},
        Storage::FileSystem::{
            FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_BACKUP_SEMANTICS,
            FILE_FLAG_OPEN_REPARSE_POINT, FILE_READ_ATTRIBUTES, FILE_TRAVERSE,
        },
        System::{
            IO::IO_STATUS_BLOCK,
            LibraryLoader::{GetModuleHandleW, GetProcAddress},
        },
    },
    w,
};

type Query = unsafe extern "system" fn(
    *const OBJECT_ATTRIBUTES,
    *mut IO_STATUS_BLOCK,
    *mut c_void,
    u32,
    FILE_INFORMATION_CLASS,
) -> NTSTATUS;

// Check the dynamically loaded signature against the SDK without importing it on older Windows.
const _: Query = windows_sys::Wdk::Storage::FileSystem::NtQueryInformationByName;

/// Opens one handle for sibling queries if Windows supports querying by name.
fn open_directory(path: &Path) -> Option<(File, Query)> {
    // SAFETY: ntdll is loaded for the process lifetime. Both names are NUL terminated.
    let symbol = unsafe {
        let module = GetModuleHandleW(w!("ntdll.dll"));
        GetProcAddress(module, c"NtQueryInformationByName".as_ptr().cast())?
    };
    // SAFETY: Query matches NtQueryInformationByName's system ABI and parameter types.
    let query: Query = unsafe { std::mem::transmute(symbol) };
    let directory = File::options()
        .access_mode(FILE_TRAVERSE)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)
        .ok()?;
    Some((directory, query))
}

/// Returns lengths for ordinary files only. All other entries and errors use the usual path walk.
pub(super) fn file_sizes(path: &Path) -> impl FnMut(&DirEntry) -> Option<u64> + '_ {
    let mut directory = None;
    move |entry| {
        if !entry.file_type().ok()?.is_file() {
            return None;
        }
        let (dir, query) = directory
            .get_or_insert_with(|| open_directory(path))
            .as_ref()?;
        let mut name: Vec<u16> = entry.file_name().encode_wide().collect();
        let bytes = u16::try_from(size_of_val(name.as_slice())).ok()?;
        let name = UNICODE_STRING {
            Length: bytes,
            MaximumLength: bytes,
            Buffer: name.as_mut_ptr(),
        };
        let attributes = OBJECT_ATTRIBUTES {
            Length: size_of::<OBJECT_ATTRIBUTES>() as u32,
            RootDirectory: dir.as_raw_handle(),
            ObjectName: &name,
            Attributes: OBJ_DONT_REPARSE,
            ..Default::default()
        };
        let mut stat = FILE_STAT_INFORMATION::default();
        let mut io = IO_STATUS_BLOCK::default();
        // SAFETY: The directory and counted UTF-16 name outlive this synchronous call. Both
        // outputs are writable and the information class matches the type and size of stat.
        let status = unsafe {
            query(
                &attributes,
                &mut io,
                (&raw mut stat).cast(),
                size_of::<FILE_STAT_INFORMATION>() as u32,
                FileStatInformation,
            )
        };
        if status != STATUS_SUCCESS
            || io.Information != size_of::<FILE_STAT_INFORMATION>()
            || stat.FileAttributes & (FILE_ATTRIBUTE_REPARSE_POINT | FILE_ATTRIBUTE_DIRECTORY) != 0
            || stat.EffectiveAccess & FILE_READ_ATTRIBUTES == 0
        {
            return None;
        }
        u64::try_from(stat.EndOfFile).ok()
    }
}

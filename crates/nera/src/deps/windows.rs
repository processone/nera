use std::fs::{self, OpenOptions};
use std::io;
use std::os::windows::ffi::OsStrExt;
use std::os::windows::fs::{symlink_dir, OpenOptionsExt};
use std::os::windows::io::AsRawHandle;
use std::path::{Component, Path, Prefix};
use std::ptr::null_mut;

use windows_sys::Win32::Storage::FileSystem::{
    GetDriveTypeW, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT,
    MAXIMUM_REPARSE_DATA_BUFFER_SIZE,
};
use windows_sys::Win32::System::Ioctl::FSCTL_SET_REPARSE_POINT;
use windows_sys::Win32::System::SystemServices::IO_REPARSE_TAG_MOUNT_POINT;
use windows_sys::Win32::System::WindowsProgramming::{
    DRIVE_CDROM, DRIVE_FIXED, DRIVE_RAMDISK, DRIVE_REMOVABLE,
};
use windows_sys::Win32::System::IO::DeviceIoControl;

pub(super) fn link_directory(source: &Path, dest: &Path) -> io::Result<()> {
    let parent = dest
        .parent()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "missing dependency parent"))?;
    // A junction is resolved on the filesystem hosting it. Keep symlinks for
    // network paths so a remote project can still refer to a client-local library.
    let Some(skip) = local_drive_prefix(source) else {
        return symlink_dir(source, dest);
    };
    if !parent
        .canonicalize()
        .is_ok_and(|path| local_drive_prefix(&path).is_some())
    {
        return symlink_dir(source, dest);
    }

    let target: Vec<_> = r"\??\"
        .encode_utf16()
        .chain(source.as_os_str().encode_wide().skip(skip))
        .collect();
    let data = mount_point_buffer(&target)?;

    // Don't publish an empty dependency directory if the filesystem rejects the
    // reparse point: deps get treats an existing directory as already fetched.
    let staging = tempfile::tempdir_in(parent)?;
    let link = staging.path().join("junction");
    fs::create_dir(&link)?;
    let dir = OpenOptions::new()
        .write(true)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_BACKUP_SEMANTICS)
        .open(&link)?;
    let mut returned = 0;
    // SAFETY: dir is an open handle to the reparse point itself. The synchronous
    // call reads data.len() initialized bytes and writes only the returned count.
    let ok = unsafe {
        DeviceIoControl(
            dir.as_raw_handle(),
            FSCTL_SET_REPARSE_POINT,
            data.as_ptr().cast(),
            data.len() as u32,
            null_mut(),
            0,
            &mut returned,
            null_mut(),
        )
    };
    if ok == 0 {
        return Err(io::Error::last_os_error());
    }
    drop(dir);
    fs::rename(link, dest)
}

fn local_drive_prefix(path: &Path) -> Option<usize> {
    let Component::Prefix(prefix) = path.components().next()? else {
        return None;
    };
    let (drive, skip) = match prefix.kind() {
        Prefix::VerbatimDisk(drive) => (drive, 4),
        Prefix::Disk(drive) => (drive, 0),
        _ => return None,
    };
    // A drive letter alone does not distinguish a local disk from a mapped share.
    let root = [u16::from(drive), u16::from(b':'), u16::from(b'\\'), 0];
    // SAFETY: root is a nul-terminated UTF-16 drive root and lives through the call.
    let drive_type = unsafe { GetDriveTypeW(root.as_ptr()) };
    matches!(
        drive_type,
        DRIVE_FIXED | DRIVE_REMOVABLE | DRIVE_CDROM | DRIVE_RAMDISK
    )
    .then_some(skip)
}

fn mount_point_buffer(target: &[u16]) -> io::Result<Vec<u8>> {
    const COMMON_HEADER_SIZE: usize = 8;
    const MOUNT_POINT_FIELDS_SIZE: usize = 8;
    let target_len = size_of_val(target);
    let print_offset = target_len + size_of::<u16>();
    let data_len = MOUNT_POINT_FIELDS_SIZE + print_offset + size_of::<u16>();
    let total_len = COMMON_HEADER_SIZE + data_len;
    if total_len > MAXIMUM_REPARSE_DATA_BUFFER_SIZE as usize {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "junction target is too long",
        ));
    }

    let mut data = Vec::with_capacity(total_len);
    data.extend(IO_REPARSE_TAG_MOUNT_POINT.to_le_bytes());
    for field in [
        data_len as u16,
        0,
        0,
        target_len as u16,
        print_offset as u16,
        0,
    ] {
        data.extend(field.to_le_bytes());
    }
    // The substitute name and the empty print name each need a UTF-16 terminator.
    for unit in target.iter().copied().chain([0, 0]) {
        data.extend(unit.to_le_bytes());
    }
    Ok(data)
}

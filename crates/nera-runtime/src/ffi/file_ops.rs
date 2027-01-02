//! Native primitives behind `file`: open files and path operations.
//!
//! `erlang/stdlib/file.erl` owns OTP's argument handling, option parsing and
//! error terms, and calls these `nera_file` primitives with plain integers
//! and strings. Everything here runs on the I/O pool and returns an
//! [`IoValue`]. Only the few system calls that differ between Unix and
//! Windows (modes, owners, links, device numbers) carry a `cfg`.

#![allow(unused_unsafe)]

use std::fs::{File, Metadata, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::Path;

use super::file_io::filename_arg;
use super::helpers::*;
use crate::file_handle;
use crate::io_value::IoValue;
use crate::process::{IoResult, ProcessContext, ProcessId};
use crate::term::ErlTerm;

pub(crate) const OPEN_READ: i64 = 1;
pub(crate) const OPEN_WRITE: i64 = 2;
pub(crate) const OPEN_APPEND: i64 = 4;
pub(crate) const OPEN_EXCLUSIVE: i64 = 8;
pub(crate) const OPEN_TRUNCATE: i64 = 16;

unsafe fn run(
    ctx: *mut ProcessContext,
    work: impl FnOnce() -> io::Result<IoValue> + Send + 'static,
) -> u64 {
    submit_io_and_wait(
        ctx,
        Box::new(move || IoResult::Value(IoValue::from_result(work()))),
    )
}

unsafe fn int_arg(term: u64) -> Option<i64> {
    ErlTerm(term).as_small_int()
}

unsafe fn handle_arg(term: u64) -> Option<u64> {
    int_arg(term).and_then(|n| u64::try_from(n).ok())
}

/// A closed or unknown handle answers `einval`, as a closed raw file does on BEAM.
fn bad_fd() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, "closed file")
}

fn is_a_directory() -> io::Error {
    #[cfg(unix)]
    return io::Error::from_raw_os_error(libc::EISDIR);
    #[cfg(not(unix))]
    return io::Error::new(io::ErrorKind::IsADirectory, "is a directory");
}

/// Windows refuses to open a directory as a file with access denied; OTP's
/// Windows driver answers every failed open of a directory with eisdir.
#[cfg(windows)]
fn open_error(path: &Path, error: io::Error) -> io::Error {
    if path.is_dir() {
        is_a_directory()
    } else {
        error
    }
}

#[cfg(not(windows))]
fn open_error(_path: &Path, error: io::Error) -> io::Error {
    error
}

/// A raw file belongs to the process that opened it; any other caller finds
/// no such file (`einval`). OTP rejects a non-owner too, with another error.
fn with_file<R>(
    handle: u64,
    caller: ProcessId,
    f: impl FnOnce(&mut File) -> io::Result<R>,
) -> io::Result<R> {
    let open = file_handle::get(handle)
        .filter(|open| open.owner == caller)
        .ok_or_else(bad_fd)?;
    let mut file = open.file.lock();
    f(&mut file)
}

fn bytes(data: Vec<u8>) -> IoValue {
    IoValue::ok(IoValue::Bytes(data))
}

/// Reads or writes at an offset without using the file's position, so an
/// append-mode file still writes where it was told (Linux appends regardless,
/// as `pwrite(2)` documents and BEAM inherits).
#[cfg(unix)]
fn read_at(file: &File, buf: &mut [u8], at: u64) -> io::Result<usize> {
    std::os::unix::fs::FileExt::read_at(file, buf, at)
}

#[cfg(unix)]
fn write_at(file: &File, buf: &[u8], at: u64) -> io::Result<usize> {
    std::os::unix::fs::FileExt::write_at(file, buf, at)
}

#[cfg(windows)]
fn read_at(file: &File, buf: &mut [u8], at: u64) -> io::Result<usize> {
    std::os::windows::fs::FileExt::seek_read(file, buf, at)
}

#[cfg(windows)]
fn write_at(file: &File, buf: &[u8], at: u64) -> io::Result<usize> {
    std::os::windows::fs::FileExt::seek_write(file, buf, at)
}

/// Windows' positional calls move the file pointer; put it back there.
#[cfg(windows)]
fn positional<R>(file: &mut File, f: impl FnOnce(&File) -> io::Result<R>) -> io::Result<R> {
    let before = file.stream_position()?;
    let result = f(file);
    file.seek(SeekFrom::Start(before))?;
    result
}

#[cfg(not(windows))]
fn positional<R>(file: &mut File, f: impl FnOnce(&File) -> io::Result<R>) -> io::Result<R> {
    f(file)
}

/// Bytes the read buffer grows by per step; a count larger than the file must
/// not size the buffer, only the data actually read does.
const READ_STEP: usize = 1 << 20;

/// Reads up to `count` bytes at `at`, growing the buffer as data arrives so
/// that an oversized count over a short file allocates only what it reads.
fn read_at_most(file: &File, count: usize, at: u64) -> io::Result<Vec<u8>> {
    let mut data: Vec<u8> = Vec::new();
    while data.len() < count {
        let step = (count - data.len()).min(READ_STEP);
        let start = data.len();
        data.try_reserve(step)
            .map_err(|_| io::Error::from(io::ErrorKind::OutOfMemory))?;
        data.resize(start + step, 0);
        let n = read_at(file, &mut data[start..], at + start as u64)?;
        data.truncate(start + n);
        if n == 0 {
            break;
        }
    }
    Ok(data)
}

fn read_up_to(file: &mut File, count: usize) -> io::Result<Vec<u8>> {
    let mut data = Vec::new();
    file.take(count as u64).read_to_end(&mut data)?;
    Ok(data)
}

/// `nera_file:open(Path, Flags)` -> `{ok, Handle} | {error, Posix}`
#[no_mangle]
pub unsafe extern "C" fn nera_rt_file_open(ctx: *mut ProcessContext, path: u64, flags: u64) -> u64 {
    let (Some(path), Some(flags)) = (filename_arg(path), int_arg(flags)) else {
        return raise_badarg(ctx);
    };
    let owner = (*ctx).pid;
    run(ctx, move || {
        let mut options = OpenOptions::new();
        options
            .read(flags & OPEN_READ != 0)
            .write(flags & OPEN_WRITE != 0 && flags & OPEN_APPEND == 0)
            .append(flags & OPEN_APPEND != 0)
            .truncate(flags & OPEN_TRUNCATE != 0);
        if flags & (OPEN_WRITE | OPEN_APPEND) != 0 {
            if flags & OPEN_EXCLUSIVE != 0 {
                options.create_new(true);
            } else {
                options.create(true);
            }
        }
        let file = options
            .open(&path)
            .map_err(|error| open_error(&path, error))?;
        if file.metadata()?.is_dir() {
            return Err(is_a_directory());
        }
        Ok(IoValue::Opened(file_handle::Unpublished::new(
            file,
            owner,
            flags & OPEN_APPEND != 0,
        )))
    })
}

/// `nera_file:close(Handle)` -> `ok | {error, einval}`
#[no_mangle]
pub unsafe extern "C" fn nera_rt_file_close(ctx: *mut ProcessContext, handle: u64) -> u64 {
    let Some(handle) = handle_arg(handle) else {
        return raise_badarg(ctx);
    };
    let closed = file_handle::close(handle, (*ctx).pid);
    with_ctx_heap(ctx, |heap| {
        let value = if closed {
            IoValue::ok_atom()
        } else {
            IoValue::error("einval")
        };
        value.into_term(heap).0
    })
}

/// `nera_file:read(Handle, Count)` -> `{ok, Binary} | eof | {error, Posix}`
#[no_mangle]
pub unsafe extern "C" fn nera_rt_file_read(
    ctx: *mut ProcessContext,
    handle: u64,
    count: u64,
) -> u64 {
    let (Some(handle), Some(count)) = (
        handle_arg(handle),
        int_arg(count).and_then(|n| usize::try_from(n).ok()),
    ) else {
        return raise_badarg(ctx);
    };
    let caller = (*ctx).pid;
    run(ctx, move || {
        let data = with_file(handle, caller, |file| read_up_to(file, count))?;
        Ok(if data.is_empty() && count > 0 {
            IoValue::atom("eof")
        } else {
            bytes(data)
        })
    })
}

/// `nera_file:read_line(Handle)` -> `{ok, Binary} | eof | {error, Posix}`
///
/// Reads a block, then moves the position back to just after the first
/// newline, so the file needs no read-ahead state.
#[no_mangle]
pub unsafe extern "C" fn nera_rt_file_read_line(ctx: *mut ProcessContext, handle: u64) -> u64 {
    let Some(handle) = handle_arg(handle) else {
        return raise_badarg(ctx);
    };
    let caller = (*ctx).pid;
    run(ctx, move || {
        let line = with_file(handle, caller, |file| {
            let mut line = Vec::new();
            loop {
                let block = read_up_to(file, 4096)?;
                match block.iter().position(|&b| b == b'\n') {
                    Some(end) => {
                        line.extend_from_slice(&block[..=end]);
                        file.seek(SeekFrom::Current(-((block.len() - end - 1) as i64)))?;
                        // A CR that ended the previous block is already in `line`.
                        if line.len() >= 2 && line[line.len() - 2] == b'\r' {
                            line.remove(line.len() - 2);
                        }
                        return Ok(line);
                    }
                    None => line.extend_from_slice(&block),
                }
                if block.is_empty() {
                    return Ok(line);
                }
            }
        })?;
        Ok(if line.is_empty() {
            IoValue::atom("eof")
        } else {
            bytes(line)
        })
    })
}

/// `nera_file:pread(Handle, Position, Count)` -> as `read`, leaving the position alone.
#[no_mangle]
pub unsafe extern "C" fn nera_rt_file_pread(
    ctx: *mut ProcessContext,
    handle: u64,
    position: u64,
    count: u64,
) -> u64 {
    let (Some(handle), Some(position), Some(count)) = (
        handle_arg(handle),
        int_arg(position).and_then(|n| u64::try_from(n).ok()),
        int_arg(count).and_then(|n| usize::try_from(n).ok()),
    ) else {
        return raise_badarg(ctx);
    };
    let caller = (*ctx).pid;
    run(ctx, move || {
        let data = with_file(handle, caller, |file| {
            positional(file, |file| read_at_most(file, count, position))
        })?;
        Ok(if data.is_empty() && count > 0 {
            IoValue::atom("eof")
        } else {
            bytes(data)
        })
    })
}

/// `nera_file:write(Handle, Data)` -> `ok | {error, Posix}`
#[no_mangle]
pub unsafe extern "C" fn nera_rt_file_write(
    ctx: *mut ProcessContext,
    handle: u64,
    data: u64,
) -> u64 {
    let (Some(handle), Some(data)) = (handle_arg(handle), iodata_to_bytes(ErlTerm(data))) else {
        return raise_badarg(ctx);
    };
    let caller = (*ctx).pid;
    run(ctx, move || {
        with_file(handle, caller, |file| file.write_all(&data))?;
        Ok(IoValue::ok_atom())
    })
}

/// `nera_file:pwrite(Handle, Position, Data)` -> `ok | {error, Posix}`
#[no_mangle]
pub unsafe extern "C" fn nera_rt_file_pwrite(
    ctx: *mut ProcessContext,
    handle: u64,
    position: u64,
    data: u64,
) -> u64 {
    let (Some(handle), Some(position), Some(data)) = (
        handle_arg(handle),
        int_arg(position).and_then(|n| u64::try_from(n).ok()),
        iodata_to_bytes(ErlTerm(data)),
    ) else {
        return raise_badarg(ctx);
    };
    let caller = (*ctx).pid;
    run(ctx, move || {
        // Windows opens an append file with append access only, which cannot
        // write at an offset; say so rather than append where none was asked.
        #[cfg(windows)]
        if file_handle::get(handle).is_some_and(|open| open.owner == caller && open.append) {
            return Err(io::ErrorKind::Unsupported.into());
        }
        with_file(handle, caller, |file| {
            let mut done = 0;
            while done < data.len() {
                match positional(file, |file| {
                    write_at(file, &data[done..], position + done as u64)
                })? {
                    0 => return Err(io::ErrorKind::WriteZero.into()),
                    n => done += n,
                }
            }
            Ok(())
        })?;
        Ok(IoValue::ok_atom())
    })
}

/// `nera_file:position(Handle, Whence, Offset)` -> `{ok, NewPosition} | {error, Posix}`
/// with Whence 0 = start, 1 = current and 2 = end.
#[no_mangle]
pub unsafe extern "C" fn nera_rt_file_position(
    ctx: *mut ProcessContext,
    handle: u64,
    whence: u64,
    offset: u64,
) -> u64 {
    let (Some(handle), Some(whence), Some(offset)) =
        (handle_arg(handle), int_arg(whence), int_arg(offset))
    else {
        return raise_badarg(ctx);
    };
    let caller = (*ctx).pid;
    run(ctx, move || {
        let target = match whence {
            0 => SeekFrom::Start(
                u64::try_from(offset).map_err(|_| io::Error::from(io::ErrorKind::InvalidInput))?,
            ),
            1 => SeekFrom::Current(offset),
            _ => SeekFrom::End(offset),
        };
        let position = with_file(handle, caller, |file| file.seek(target))?;
        Ok(IoValue::ok(IoValue::Int(position as i64)))
    })
}

/// `nera_file:truncate(Handle)` cuts the file at the current position.
#[no_mangle]
pub unsafe extern "C" fn nera_rt_file_truncate(ctx: *mut ProcessContext, handle: u64) -> u64 {
    let Some(handle) = handle_arg(handle) else {
        return raise_badarg(ctx);
    };
    let caller = (*ctx).pid;
    run(ctx, move || {
        with_file(handle, caller, |file| {
            let position = file.stream_position()?;
            file.set_len(position)
        })?;
        Ok(IoValue::ok_atom())
    })
}

/// `nera_file:sync(Handle, DataOnly)` flushes to disk.
#[no_mangle]
pub unsafe extern "C" fn nera_rt_file_sync(
    ctx: *mut ProcessContext,
    handle: u64,
    data_only: u64,
) -> u64 {
    let Some(handle) = handle_arg(handle) else {
        return raise_badarg(ctx);
    };
    let data_only = ErlTerm(data_only) == ErlTerm::atom(crate::atom_table::ATOM_TRUE);
    let caller = (*ctx).pid;
    run(ctx, move || {
        with_file(handle, caller, |file| {
            if data_only {
                file.sync_data()
            } else {
                file.sync_all()
            }
        })?;
        Ok(IoValue::ok_atom())
    })
}

// ---------------------------------------------------------------------------
// Paths
// ---------------------------------------------------------------------------

fn seconds(time: io::Result<std::time::SystemTime>) -> i64 {
    match time.map(|t| t.duration_since(std::time::UNIX_EPOCH)) {
        Ok(Ok(after)) => after.as_secs() as i64,
        Ok(Err(before)) => -(before.duration().as_secs() as i64),
        Err(_) => 0,
    }
}

/// Fields `std` does not expose portably: (mode, links, major, minor, inode, uid, gid, ctime).
/// As OTP reports them, `major_device` is the device holding the file and
/// `minor_device` is the device the file itself stands for.
#[cfg(unix)]
fn raw_fields(meta: &Metadata) -> [i64; 8] {
    use std::os::unix::fs::MetadataExt;
    [
        i64::from(meta.mode()),
        meta.nlink() as i64,
        meta.dev() as i64,
        meta.rdev() as i64,
        meta.ino() as i64,
        i64::from(meta.uid()),
        i64::from(meta.gid()),
        meta.ctime(),
    ]
}

#[cfg(not(unix))]
fn raw_fields(meta: &Metadata) -> [i64; 8] {
    let kind = if meta.is_dir() { 0o040000 } else { 0o100000 };
    let permissions = if meta.permissions().readonly() {
        0o444
    } else {
        0o666
    };
    [
        kind | permissions,
        1,
        0,
        0,
        0,
        0,
        0,
        seconds(meta.created()),
    ]
}

/// The caller's access to the path, from the system's own check.
fn access(path: &Path, meta: &Metadata) -> &'static str {
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt;
        let Ok(c_path) = std::ffi::CString::new(path.as_os_str().as_bytes()) else {
            return "none";
        };
        // SAFETY: c_path is a valid NUL-terminated string for the call.
        let can = |mode| unsafe { libc::access(c_path.as_ptr(), mode) } == 0;
        let _ = meta;
        match (can(libc::R_OK), can(libc::W_OK)) {
            (true, true) => "read_write",
            (true, false) => "read",
            (false, true) => "write",
            (false, false) => "none",
        }
    }
    #[cfg(not(unix))]
    {
        let _ = path;
        if meta.permissions().readonly() {
            "read"
        } else {
            "read_write"
        }
    }
}

fn file_type(meta: &Metadata) -> &'static str {
    let kind = meta.file_type();
    if kind.is_file() {
        return "regular";
    }
    if kind.is_dir() {
        return "directory";
    }
    if kind.is_symlink() {
        return "symlink";
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::FileTypeExt;
        if kind.is_block_device() || kind.is_char_device() {
            return "device";
        }
    }
    "other"
}

/// The `#file_info{}` fields in record order with times as POSIX seconds:
/// size, type, access, atime, mtime, ctime, mode, links, major_device,
/// minor_device, inode, uid, gid.
fn info_value(path: &Path, meta: &Metadata) -> IoValue {
    let [mode, links, major, minor, inode, uid, gid, ctime] = raw_fields(meta);
    IoValue::Tuple(vec![
        IoValue::Int(meta.len() as i64),
        IoValue::atom(file_type(meta)),
        IoValue::atom(access(path, meta)),
        IoValue::Int(seconds(meta.accessed())),
        IoValue::Int(seconds(meta.modified())),
        IoValue::Int(ctime),
        IoValue::Int(mode),
        IoValue::Int(links),
        IoValue::Int(major),
        IoValue::Int(minor),
        IoValue::Int(inode),
        IoValue::Int(uid),
        IoValue::Int(gid),
    ])
}

/// `nera_file:stat(Path, FollowLinks)` -> `{ok, InfoTuple} | {error, Posix}`
#[no_mangle]
pub unsafe extern "C" fn nera_rt_file_stat(
    ctx: *mut ProcessContext,
    path: u64,
    follow: u64,
) -> u64 {
    let Some(path) = filename_arg(path) else {
        return raise_badarg(ctx);
    };
    let follow = ErlTerm(follow) == ErlTerm::atom(crate::atom_table::ATOM_TRUE);
    run(ctx, move || {
        let meta = if follow {
            std::fs::metadata(&path)?
        } else {
            std::fs::symlink_metadata(&path)?
        };
        Ok(IoValue::ok(info_value(&path, &meta)))
    })
}

/// `nera_file:set_info(Path, Mode, Atime, Mtime)`; each of the three is an
/// integer or `undefined` to leave it as it is. Times are POSIX seconds.
#[no_mangle]
pub unsafe extern "C" fn nera_rt_file_set_info(
    ctx: *mut ProcessContext,
    path: u64,
    mode: u64,
    atime: u64,
    mtime: u64,
) -> u64 {
    let Some(path) = filename_arg(path) else {
        return raise_badarg(ctx);
    };
    let optional = |term: u64| match ErlTerm(term).as_small_int() {
        Some(n) => Ok(Some(n)),
        None if ErlTerm(term) == ErlTerm::atom(global_atom_table_intern("undefined")) => Ok(None),
        None => Err(()),
    };
    let (Ok(mode), Ok(atime), Ok(mtime)) = (optional(mode), optional(atime), optional(mtime))
    else {
        return raise_badarg(ctx);
    };
    run(ctx, move || {
        if let Some(mode) = mode {
            set_mode(&path, mode)?;
        }
        if atime.is_some() || mtime.is_some() {
            set_times(&path, atime, mtime)?;
        }
        Ok(IoValue::ok_atom())
    })
}

/// Sets access and modification times (POSIX seconds) without needing read
/// access to the file's data, so a mode-0 file can still be touched.
#[cfg(unix)]
fn set_times(path: &Path, atime: Option<i64>, mtime: Option<i64>) -> io::Result<()> {
    use std::os::unix::ffi::OsStrExt;
    let c_path = std::ffi::CString::new(path.as_os_str().as_bytes())
        .map_err(|_| io::Error::from(io::ErrorKind::InvalidInput))?;
    let spec = |secs: Option<i64>| match secs {
        Some(secs) => libc::timespec {
            tv_sec: secs as libc::time_t,
            tv_nsec: 0,
        },
        None => libc::timespec {
            tv_sec: 0,
            tv_nsec: libc::UTIME_OMIT,
        },
    };
    let times = [spec(atime), spec(mtime)];
    // SAFETY: c_path is NUL-terminated and times holds the two timespecs the call reads.
    let status = unsafe { libc::utimensat(libc::AT_FDCWD, c_path.as_ptr(), times.as_ptr(), 0) };
    if status == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

/// FILE_WRITE_ATTRIBUTES alone, with backup semantics so a directory opens too.
#[cfg(windows)]
fn set_times(path: &Path, atime: Option<i64>, mtime: Option<i64>) -> io::Result<()> {
    use std::os::windows::fs::OpenOptionsExt;
    const FILE_WRITE_ATTRIBUTES: u32 = 0x100;
    const FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x0200_0000;
    let file = OpenOptions::new()
        .access_mode(FILE_WRITE_ATTRIBUTES)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS)
        .open(path)?;
    let at = |secs: i64| std::time::UNIX_EPOCH + std::time::Duration::from_secs(secs.max(0) as u64);
    let mut times = std::fs::FileTimes::new();
    if let Some(secs) = atime {
        times = times.set_accessed(at(secs));
    }
    if let Some(secs) = mtime {
        times = times.set_modified(at(secs));
    }
    file.set_times(times)
}

fn global_atom_table_intern(name: &str) -> u32 {
    crate::atom_table::global_atom_table().intern(name)
}

#[cfg(unix)]
fn set_mode(path: &Path, mode: i64) -> io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(
        path,
        std::fs::Permissions::from_mode((mode & 0o7777) as u32),
    )
}

#[cfg(not(unix))]
fn set_mode(path: &Path, mode: i64) -> io::Result<()> {
    let mut permissions = std::fs::metadata(path)?.permissions();
    permissions.set_readonly(mode & 0o200 == 0);
    std::fs::set_permissions(path, permissions)
}

/// `nera_file:set_owner(Path, Uid, Gid)`; `undefined` leaves one as it is.
#[no_mangle]
pub unsafe extern "C" fn nera_rt_file_set_owner(
    ctx: *mut ProcessContext,
    path: u64,
    uid: u64,
    gid: u64,
) -> u64 {
    let Some(path) = filename_arg(path) else {
        return raise_badarg(ctx);
    };
    // `undefined` leaves an id alone; any other value must be a usable id, and
    // u32::MAX is chown's own "unchanged" marker.
    let id = |term: u64| match ErlTerm(term).as_small_int() {
        Some(n) => u32::try_from(n)
            .ok()
            .filter(|id| *id != u32::MAX)
            .map(Some)
            .ok_or(()),
        None if ErlTerm(term) == ErlTerm::atom(global_atom_table_intern("undefined")) => Ok(None),
        None => Err(()),
    };
    let (Ok(uid), Ok(gid)) = (id(uid), id(gid)) else {
        return raise_badarg(ctx);
    };
    run(ctx, move || {
        set_owner(&path, uid, gid)?;
        Ok(IoValue::ok_atom())
    })
}

#[cfg(unix)]
fn set_owner(path: &Path, uid: Option<u32>, gid: Option<u32>) -> io::Result<()> {
    use std::os::unix::ffi::OsStrExt;
    let c_path = std::ffi::CString::new(path.as_os_str().as_bytes())
        .map_err(|_| io::Error::from(io::ErrorKind::InvalidInput))?;
    // A u32::MAX id tells chown to leave that id unchanged.
    // SAFETY: c_path is a valid NUL-terminated string for the call.
    let status = unsafe {
        libc::chown(
            c_path.as_ptr(),
            uid.unwrap_or(u32::MAX),
            gid.unwrap_or(u32::MAX),
        )
    };
    if status == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

#[cfg(not(unix))]
fn set_owner(_path: &Path, _uid: Option<u32>, _gid: Option<u32>) -> io::Result<()> {
    Err(io::Error::from(io::ErrorKind::Unsupported))
}

/// `nera_file:read_link(Path)` -> `{ok, Target} | {error, Posix}`
#[no_mangle]
pub unsafe extern "C" fn nera_rt_file_read_link(ctx: *mut ProcessContext, path: u64) -> u64 {
    let Some(path) = filename_arg(path) else {
        return raise_badarg(ctx);
    };
    run(ctx, move || {
        // As OTP, einval for a target that is not text.
        let target = std::fs::read_link(&path)?
            .into_os_string()
            .into_string()
            .map_err(|_| io::Error::from(io::ErrorKind::InvalidData))?;
        Ok(IoValue::ok(IoValue::Text(target)))
    })
}

/// `nera_file:make_symlink(Target, Link)`
#[no_mangle]
pub unsafe extern "C" fn nera_rt_file_make_symlink(
    ctx: *mut ProcessContext,
    target: u64,
    link: u64,
) -> u64 {
    let (Some(target), Some(link)) = (filename_arg(target), filename_arg(link)) else {
        return raise_badarg(ctx);
    };
    run(ctx, move || {
        make_symlink(&target, &link)?;
        Ok(IoValue::ok_atom())
    })
}

#[cfg(unix)]
fn make_symlink(target: &Path, link: &Path) -> io::Result<()> {
    std::os::unix::fs::symlink(target, link)
}

#[cfg(windows)]
fn make_symlink(target: &Path, link: &Path) -> io::Result<()> {
    if target.is_dir() {
        std::os::windows::fs::symlink_dir(target, link)
    } else {
        std::os::windows::fs::symlink_file(target, link)
    }
}

/// One-path operations that share a shape: delete, make_dir, del_dir.
unsafe fn path_op(ctx: *mut ProcessContext, path: u64, op: fn(&Path) -> io::Result<()>) -> u64 {
    let Some(path) = filename_arg(path) else {
        return raise_badarg(ctx);
    };
    run(ctx, move || {
        op(&path)?;
        Ok(IoValue::ok_atom())
    })
}

#[no_mangle]
pub unsafe extern "C" fn nera_rt_file_delete(ctx: *mut ProcessContext, path: u64) -> u64 {
    path_op(ctx, path, |p| std::fs::remove_file(p))
}

#[no_mangle]
pub unsafe extern "C" fn nera_rt_file_make_dir(ctx: *mut ProcessContext, path: u64) -> u64 {
    path_op(ctx, path, |p| std::fs::create_dir(p))
}

#[no_mangle]
pub unsafe extern "C" fn nera_rt_file_del_dir(ctx: *mut ProcessContext, path: u64) -> u64 {
    path_op(ctx, path, |p| std::fs::remove_dir(p))
}

#[no_mangle]
pub unsafe extern "C" fn nera_rt_file_set_cwd(ctx: *mut ProcessContext, path: u64) -> u64 {
    let Some(path) = filename_arg(path) else {
        return raise_badarg(ctx);
    };
    run(ctx, move || {
        // OTP refuses a folder get_cwd/0 could not give back as characters.
        if path.to_str().is_none() {
            return Ok(IoValue::error("no_translation"));
        }
        std::env::set_current_dir(&path)?;
        Ok(IoValue::ok_atom())
    })
}

/// `nera_file:rename(From, To)`
#[no_mangle]
pub unsafe extern "C" fn nera_rt_file_rename(ctx: *mut ProcessContext, from: u64, to: u64) -> u64 {
    let (Some(from), Some(to)) = (filename_arg(from), filename_arg(to)) else {
        return raise_badarg(ctx);
    };
    run(ctx, move || {
        std::fs::rename(&from, &to)?;
        Ok(IoValue::ok_atom())
    })
}

/// `nera_file:local_offset(PosixSeconds)` -> seconds east of UTC at that
/// instant, from the system time zone. Windows has no binding here yet and
/// reports 0, which reads local times as universal.
#[no_mangle]
pub unsafe extern "C" fn nera_rt_file_local_offset(ctx: *mut ProcessContext, posix: u64) -> u64 {
    let Some(posix) = int_arg(posix) else {
        return raise_badarg(ctx);
    };
    integer_term(ctx, local_offset(posix))
}

#[cfg(unix)]
fn local_offset(posix: i64) -> i64 {
    let time = posix as libc::time_t;
    // SAFETY: tm is plain data that localtime_r fills; both pointers are valid for the call.
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    if unsafe { libc::localtime_r(&time, &mut tm) }.is_null() {
        return 0;
    }
    // tm_gmtoff is a 32-bit long on some targets.
    #[allow(clippy::useless_conversion)]
    let offset = i64::from(tm.tm_gmtoff);
    offset
}

#[cfg(not(unix))]
fn local_offset(_posix: i64) -> i64 {
    0
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    /// A file whose byte at offset `i` is `i % 251`, so a read of the wrong
    /// region differs from a read of the right one.
    fn patterned_file(len: usize) -> File {
        let mut file = tempfile::tempfile().unwrap();
        file.write_all(&(0..len).map(|i| (i % 251) as u8).collect::<Vec<_>>())
            .unwrap();
        file
    }

    fn pattern(from: usize, to: usize) -> Vec<u8> {
        (from..to).map(|i| (i % 251) as u8).collect()
    }

    // Intent: a pread count far beyond the file must not size the buffer; an
    // eager `vec![0; count]` aborts here.
    #[test]
    fn oversized_count_reads_only_the_file() {
        let file = patterned_file(10);
        assert_eq!(
            read_at_most(&file, usize::MAX / 2, 4).unwrap(),
            pattern(4, 10)
        );
        assert!(read_at_most(&file, usize::MAX / 2, 100).unwrap().is_empty());
    }

    // Intent: a read longer than one step continues at the right offset.
    #[test]
    fn reads_across_steps() {
        let file = patterned_file(READ_STEP + 5);
        assert_eq!(
            read_at_most(&file, READ_STEP + 100, 1).unwrap(),
            pattern(1, READ_STEP + 5)
        );
    }
}

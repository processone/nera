//! File I/O operations: read_file, write_file, list_dir, get_cwd.

#![allow(unused_unsafe)]

use super::helpers::*;
use crate::atom_table::{ATOM_BADARG, ATOM_ERROR};
use crate::process::ProcessContext;
use crate::term::*;

// ---------------------------------------------------------------------------
// File I/O helpers
// ---------------------------------------------------------------------------

/// Extract a filename from an ErlTerm that is either a binary or a list of
/// character codes. Returns `None` if the term is neither.
/// # Safety
/// All input terms and reachable objects must remain live and unmoved by GC
/// for this call. Binary backing bytes must not be concurrently mutated.
pub(super) unsafe fn term_to_filename(term: ErlTerm) -> Option<String> {
    if term.is_binary() {
        // Binary → extract raw bytes → UTF-8 string
        let bytes = unsafe { term.binary_bytes_any()? };
        std::str::from_utf8(bytes).ok().map(|s| s.to_owned())
    } else if term.is_cons() || term.is_nil() {
        // List of character codes → String
        crate::bif::term_to_string(term).ok()
    } else {
        None
    }
}

/// A path the runtime hands back to Erlang, in the form OTP gives on the host.
pub(crate) fn otp_path_text(path: &std::path::Path) -> String {
    let text = path.to_string_lossy();
    if cfg!(windows) {
        otp_windows_path(&text)
    } else {
        text.into_owned()
    }
}

/// OTP's Windows form of a path it returns: without the `\\?\` long-path
/// prefix, with a lower-case drive letter and forward slashes, as
/// `normalize_path_result` in OTP's `win_prim_file.c` makes it.
fn otp_windows_path(text: &str) -> String {
    let text = if let Some(share) = text.strip_prefix(r"\\?\UNC\") {
        format!(r"\\{share}")
    } else {
        text.strip_prefix(r"\\?\").unwrap_or(text).to_owned()
    };
    let mut chars: Vec<char> = text
        .chars()
        .map(|c| if c == '\\' { '/' } else { c })
        .collect();
    if chars.get(1) == Some(&':') {
        chars[0] = chars[0].to_ascii_lowercase();
    }
    chars.into_iter().collect()
}

// ---------------------------------------------------------------------------
// file module — File I/O BIFs
// ---------------------------------------------------------------------------

unsafe fn native_filename(term: u64) -> Option<String> {
    term_to_filename(ErlTerm(term)).filter(|path| !path.contains('\0'))
}

unsafe fn badarg(ctx: *mut ProcessContext) -> u64 {
    let terms = [ErlTerm::atom(ATOM_ERROR), ErlTerm::atom(ATOM_BADARG)];
    with_ctx_heap(ctx, |heap| heap.alloc_tuple(&terms).0)
}

/// file:read_file(Filename) -> {ok, Binary} | {error, Reason}
///
/// Reads the entire contents of `Filename` and returns them as a binary.
/// Submits to the I/O pool and suspends.
#[no_mangle]
pub unsafe extern "C" fn nera_rt_file_read_file(
    ctx: *mut ProcessContext,
    filename_term: u64,
) -> u64 {
    use crate::process::IoResult;
    let Some(filename) = native_filename(filename_term) else {
        return badarg(ctx);
    };

    submit_io_and_wait(
        ctx,
        Box::new(move || match std::fs::read(&filename) {
            Ok(bytes) => IoResult::OkBytes(bytes),
            Err(e) => IoResult::Err(e),
        }),
    )
}

/// file:write_file(Filename, Data) -> ok | {error, Reason}
///
/// Writes `Data` (a binary or iolist) to `Filename`, creating or truncating
/// the file. Extracts data from the heap first, then submits to the I/O pool.
#[no_mangle]
pub unsafe extern "C" fn nera_rt_file_write_file(
    ctx: *mut ProcessContext,
    filename_term: u64,
    data_term: u64,
) -> u64 {
    use crate::process::IoResult;
    let Some(filename) = native_filename(filename_term) else {
        return badarg(ctx);
    };

    let Some(bytes) = iodata_to_bytes(ErlTerm(data_term)) else {
        return badarg(ctx);
    };

    submit_io_and_wait(
        ctx,
        Box::new(move || match std::fs::write(&filename, &bytes) {
            Ok(()) => IoResult::Ok,
            Err(e) => IoResult::Err(e),
        }),
    )
}

/// file:list_dir(Dir) -> {ok, [Filename]} | {error, Reason}
///
/// Names that are not valid UTF-8 are left out, as OTP's `list_dir/1` does.
#[no_mangle]
pub unsafe extern "C" fn nera_rt_file_list_dir(ctx: *mut ProcessContext, dir_term: u64) -> u64 {
    use crate::process::IoResult;
    let Some(dir) = native_filename(dir_term) else {
        return badarg(ctx);
    };

    submit_io_and_wait(
        ctx,
        Box::new(move || {
            let names = std::fs::read_dir(&dir).and_then(|entries| {
                entries
                    .map(|entry| entry.map(|e| e.file_name().into_string().ok()))
                    .filter_map(Result::transpose)
                    .collect::<std::io::Result<Vec<_>>>()
            });
            match names {
                Ok(names) => IoResult::OkNames(names),
                Err(e) => IoResult::Err(e),
            }
        }),
    )
}

/// file:get_cwd() -> {ok, Dir} | {error, enoent}
///
/// The working directory as a character list. Reading it is a single cheap
/// call, so it runs on the calling scheduler instead of the I/O pool.
#[no_mangle]
pub unsafe extern "C" fn nera_rt_file_get_cwd(ctx: *mut ProcessContext) -> u64 {
    let ok = ErlTerm::atom(crate::atom_table::ATOM_OK);
    match std::env::current_dir() {
        Ok(dir) => {
            let points = path_points(&dir);
            with_ctx_heap(ctx, |heap| {
                let chars = heap.alloc_list_from_slice(&points);
                heap.alloc_tuple(&[ok, chars]).0
            })
        }
        Err(_) => {
            let reason = ErlTerm::atom(crate::atom_table::global_atom_table().intern("enoent"));
            let error = ErlTerm::atom(crate::atom_table::global_atom_table().intern("error"));
            with_ctx_heap(ctx, |heap| heap.alloc_tuple(&[error, reason]).0)
        }
    }
}

fn path_points(path: &std::path::Path) -> Vec<ErlTerm> {
    otp_path_text(path)
        .chars()
        .map(|c| ErlTerm::small_int(c as i64))
        .collect()
}

/// Resolve a Windows drive's working directory without changing the process CWD.
#[no_mangle]
pub unsafe extern "C" fn nera_rt_drive_cwd(ctx: *mut ProcessContext, drive: u64) -> u64 {
    if cfg!(windows) {
        let drive = ErlTerm(drive)
            .as_small_int()
            .and_then(|n| u8::try_from(n).ok())
            .filter(u8::is_ascii_alphabetic);
        if let Some(drive) = drive {
            // On Windows, absolute uses GetFullPathNameW, including its drive-relative lookup.
            if let Ok(path) = std::path::absolute(format!("{}:.", char::from(drive))) {
                let points = path_points(&path);
                return with_ctx_heap(ctx, |heap| heap.alloc_list_from_slice(&points).0);
            }
        }
    }
    ErlTerm::atom(crate::atom_table::ATOM_FALSE).0
}

#[cfg(test)]
mod tests {
    use super::otp_windows_path;

    /// Intent: on Windows, file:get_cwd/0 and os:find_executable/1 answer as
    /// OTP 29 does there, for example "c:/Users/dev/AppData/Local/Temp".
    #[test]
    fn windows_paths_take_otps_form() {
        let cases = [
            (
                r"C:\Users\dev\AppData\Local\Temp",
                "c:/Users/dev/AppData/Local/Temp",
            ),
            (
                r"C:\WINDOWS\system32\cmd.exe",
                "c:/WINDOWS/system32/cmd.exe",
            ),
            (r"\\?\D:\Build Cache\nera", "d:/Build Cache/nera"),
            (r"\\?\UNC\fileserver\share\logs", "//fileserver/share/logs"),
            (r"\\fileserver\share", "//fileserver/share"),
            ("c:/already/otp", "c:/already/otp"),
        ];
        for (native, otp) in cases {
            assert_eq!(otp_windows_path(native), otp, "{native}");
        }
    }
}

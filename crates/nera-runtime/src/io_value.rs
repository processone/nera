//! Terms built off the scheduler thread.
//!
//! Pool threads cannot allocate on a process heap, so operations that return
//! tuples, lists or text describe the result with an [`IoValue`] and the
//! resumed process turns it into a term. File, directory and address
//! operations share this one description and one error table, so no backend
//! carries its own copy of either.

use crate::atom_table::global_atom_table;
use crate::heap::ProcessHeap;
use crate::term::ErlTerm;

/// A term described without heap addresses.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum IoValue {
    Atom(String),
    Int(i64),
    Bytes(Vec<u8>),
    /// An Erlang string: a list of Unicode code points.
    Text(String),
    Tuple(Vec<IoValue>),
    List(Vec<IoValue>),
    /// A file opened on the pool; it gets its handle when it reaches the process.
    Opened(crate::file_handle::Unpublished),
}

impl IoValue {
    pub fn atom(name: &str) -> Self {
        Self::Atom(name.to_owned())
    }

    pub fn ok(value: IoValue) -> Self {
        Self::Tuple(vec![Self::atom("ok"), value])
    }

    pub fn ok_atom() -> Self {
        Self::atom("ok")
    }

    pub fn error(reason: &str) -> Self {
        Self::Tuple(vec![Self::atom("error"), Self::atom(reason)])
    }

    /// `{error, Posix}` for a failed system call.
    pub fn from_error(error: &std::io::Error) -> Self {
        Self::error(posix_name(error))
    }

    pub fn from_result(result: std::io::Result<IoValue>) -> Self {
        result.unwrap_or_else(|error| Self::from_error(&error))
    }

    pub fn into_term(self, heap: &mut ProcessHeap) -> ErlTerm {
        match self {
            Self::Atom(name) => ErlTerm::atom(global_atom_table().intern(&name)),
            Self::Int(value) => match ErlTerm::try_small_int(value) {
                Some(term) => term,
                None => crate::bigint::bigint_to_term(heap, value.into()),
            },
            Self::Bytes(bytes) => heap.alloc_binary_auto(&bytes),
            Self::Text(text) => {
                let chars: Vec<ErlTerm> = text
                    .chars()
                    .map(|c| ErlTerm::small_int(i64::from(u32::from(c))))
                    .collect();
                heap.alloc_list_from_slice(&chars)
            }
            Self::Tuple(items) => {
                let terms: Vec<ErlTerm> =
                    items.into_iter().map(|item| item.into_term(heap)).collect();
                heap.alloc_tuple(&terms)
            }
            Self::List(items) => {
                let terms: Vec<ErlTerm> =
                    items.into_iter().map(|item| item.into_term(heap)).collect();
                heap.alloc_list_from_slice(&terms)
            }
            // A second delivery of the same completion finds the file gone.
            Self::Opened(file) => match file.publish() {
                Some(handle) => Self::ok(Self::Int(handle as i64)).into_term(heap),
                None => Self::error("einval").into_term(heap),
            },
        }
    }
}

/// The OTP POSIX name of a failed system call. Unix reads the errno; other
/// targets fall back to the portable error kind, which covers the errors a
/// program is expected to handle.
pub fn posix_name(error: &std::io::Error) -> &'static str {
    #[cfg(unix)]
    if let Some(name) = error.raw_os_error().and_then(errno_name) {
        return name;
    }
    #[cfg(windows)]
    if let Some(name) = error.raw_os_error().and_then(windows_error_name) {
        return name;
    }
    kind_name(error.kind())
}

/// Windows errors whose OTP name the portable error kind does not give, named
/// as `windows_to_posix_errno` in OTP's `win_prim_file.c` names them.
#[cfg(windows)]
fn windows_error_name(code: i32) -> Option<&'static str> {
    // ERROR_PRIVILEGE_NOT_HELD: the account may not make symbolic links.
    const ERROR_PRIVILEGE_NOT_HELD: i32 = 1314;
    match code {
        ERROR_PRIVILEGE_NOT_HELD => Some("eperm"),
        _ => None,
    }
}

#[cfg(unix)]
fn errno_name(errno: i32) -> Option<&'static str> {
    Some(match errno {
        libc::EPERM => "eperm",
        libc::ENOENT => "enoent",
        libc::EIO => "eio",
        libc::EBADF => "ebadf",
        libc::ENOMEM => "enomem",
        libc::EACCES => "eacces",
        libc::EBUSY => "ebusy",
        libc::EEXIST => "eexist",
        libc::EXDEV => "exdev",
        libc::ENOTDIR => "enotdir",
        libc::EISDIR => "eisdir",
        libc::EINVAL => "einval",
        libc::ENFILE => "enfile",
        libc::EMFILE => "emfile",
        libc::EFBIG => "efbig",
        libc::ENOSPC => "enospc",
        libc::ESPIPE => "espipe",
        libc::EROFS => "erofs",
        libc::EMLINK => "emlink",
        libc::EPIPE => "epipe",
        libc::ENAMETOOLONG => "enametoolong",
        // OTP reports a non-empty directory as eexist.
        libc::ENOTEMPTY => "eexist",
        libc::ELOOP => "eloop",
        libc::ENOTSUP => "enotsup",
        libc::ECONNREFUSED => "econnrefused",
        libc::ECONNRESET => "econnreset",
        libc::ECONNABORTED => "econnaborted",
        libc::ETIMEDOUT => "etimedout",
        libc::EADDRINUSE => "eaddrinuse",
        libc::EADDRNOTAVAIL => "eaddrnotavail",
        libc::ENOTCONN => "enotconn",
        libc::EHOSTUNREACH => "ehostunreach",
        libc::ENETUNREACH => "enetunreach",
        libc::ENOTSOCK => "enotsock",
        libc::EDESTADDRREQ => "edestaddrreq",
        libc::EMSGSIZE => "emsgsize",
        libc::EAFNOSUPPORT => "eafnosupport",
        libc::EILSEQ => "eilseq",
        _ => return None,
    })
}

fn kind_name(kind: std::io::ErrorKind) -> &'static str {
    use std::io::ErrorKind::*;
    match kind {
        NotFound => "enoent",
        PermissionDenied => "eacces",
        AlreadyExists => "eexist",
        NotADirectory => "enotdir",
        IsADirectory => "eisdir",
        DirectoryNotEmpty => "eexist",
        ConnectionRefused => "econnrefused",
        ConnectionReset => "econnreset",
        ConnectionAborted => "econnaborted",
        NotConnected => "enotconn",
        AddrInUse => "eaddrinuse",
        AddrNotAvailable => "eaddrnotavail",
        BrokenPipe => "epipe",
        TimedOut => "etimedout",
        StorageFull => "enospc",
        ReadOnlyFilesystem => "erofs",
        InvalidInput | InvalidData => "einval",
        Unsupported => "enotsup",
        _ => "einval",
    }
}

#[cfg(all(test, windows))]
mod windows_tests {
    use super::posix_name;

    /// Intent: a symbolic link the account may not make answers eperm on
    /// Windows, as OTP 29 does there; 1314 is ERROR_PRIVILEGE_NOT_HELD.
    #[test]
    fn windows_privilege_error_is_eperm() {
        assert_eq!(
            posix_name(&std::io::Error::from_raw_os_error(1314)),
            "eperm"
        );
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[test]
    fn errno_names_follow_otp_posix_atoms() {
        let cases: &[(i32, &str)] = &[
            (libc::ENOENT, "enoent"),
            (libc::ENOTDIR, "enotdir"),
            (libc::ENOTEMPTY, "eexist"),
            (libc::EEXIST, "eexist"),
            (libc::EISDIR, "eisdir"),
            (libc::EXDEV, "exdev"),
        ];
        for (errno, name) in cases {
            assert_eq!(
                posix_name(&std::io::Error::from_raw_os_error(*errno)),
                *name
            );
        }
    }
}

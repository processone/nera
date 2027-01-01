//! Open files for `file:open/2`.
//!
//! A handle is an ever-increasing positive integer, never reused, so a stale
//! handle finds nothing instead of someone else's file. The registry has no
//! platform-specific code; only the system calls in `ffi::file_ops` differ.
//! A file closes when its owner exits, as a raw file does on BEAM.

use std::collections::HashMap;
use std::fs::File;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, LazyLock};

use parking_lot::Mutex;

use crate::process::ProcessId;

pub(crate) struct OpenFile {
    pub(crate) owner: ProcessId,
    /// Opened for append, where Windows grants no data-write access for a positional write.
    #[cfg_attr(not(windows), allow(dead_code))]
    pub(crate) append: bool,
    pub(crate) file: Mutex<File>,
}

static NEXT_HANDLE: AtomicU64 = AtomicU64::new(1);
static FILES: LazyLock<Mutex<HashMap<u64, Arc<OpenFile>>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

pub(crate) fn register(file: File, owner: ProcessId, append: bool) -> u64 {
    let handle = NEXT_HANDLE.fetch_add(1, Ordering::Relaxed);
    FILES.lock().insert(
        handle,
        Arc::new(OpenFile {
            owner,
            append,
            file: Mutex::new(file),
        }),
    );
    handle
}

pub(crate) fn get(handle: u64) -> Option<Arc<OpenFile>> {
    FILES.lock().get(&handle).cloned()
}

/// Only the owner may close a raw file.
pub(crate) fn close(handle: u64, caller: ProcessId) -> bool {
    let mut files = FILES.lock();
    if files.get(&handle).is_some_and(|open| open.owner == caller) {
        files.remove(&handle);
        return true;
    }
    false
}

/// A file opened on the I/O pool, not yet handed to its process. It is
/// registered only when the completion reaches the process, so a process
/// that exited while the open ran never gets a descriptor it cannot close:
/// the last clone dropped unpublished closes the file.
#[derive(Clone, Debug)]
pub struct Unpublished(Arc<(ProcessId, bool, Mutex<Option<File>>)>);

impl Unpublished {
    pub fn new(file: File, owner: ProcessId, append: bool) -> Self {
        Self(Arc::new((owner, append, Mutex::new(Some(file)))))
    }

    /// The handle, or `None` if this was published already.
    pub fn publish(&self) -> Option<u64> {
        let file = self.0 .2.lock().take()?;
        Some(register(file, self.0 .0, self.0 .1))
    }
}

impl PartialEq for Unpublished {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

impl Eq for Unpublished {}

pub(crate) fn close_all_for_pid(pid: ProcessId) {
    FILES.lock().retain(|_, open| open.owner != pid);
}

#[cfg(test)]
mod tests {
    use super::*;

    // Intent: a closed or owner-exited file's handle is dead for good, not
    // reissued to the next file.
    #[test]
    fn handles_are_never_reused_and_owner_exit_closes() {
        let dir = tempfile::tempdir().unwrap();
        let open = |name: &str| File::create(dir.path().join(name)).unwrap();
        let owner = ProcessId::new(7_001);
        let first = register(open("a"), owner, false);
        let second = register(open("b"), ProcessId::new(7_002), false);
        assert!(close(first, owner));
        assert!(!close(first, owner));
        let third = register(open("c"), owner, false);
        assert!(third > second && third > first);
        close_all_for_pid(owner);
        assert!(get(third).is_none());
        assert!(get(second).is_some());
        let pending = Unpublished::new(open("d"), owner, false);
        let kept = pending.clone();
        let published = kept.publish().expect("first publish");
        assert!(get(published).is_some() && pending.publish().is_none());
        assert!(close(published, owner));
        assert!(!close(second, owner), "only the owner may close");
        assert!(close(second, ProcessId::new(7_002)));
    }

    // An open whose completion never reaches its process closes the
    // descriptor. The write end of a pipe shows it: the read end sees end of
    // file only once every copy is closed.
    #[cfg(unix)]
    #[test]
    fn discarded_open_closes_its_descriptor() {
        use std::os::fd::FromRawFd;
        let mut ends = [0 as libc::c_int; 2];
        assert_eq!(unsafe { libc::pipe(ends.as_mut_ptr()) }, 0);
        let mut reader = unsafe { File::from_raw_fd(ends[0]) };
        let pending = Unpublished::new(
            unsafe { File::from_raw_fd(ends[1]) },
            ProcessId::new(7_003),
            false,
        );
        let duplicate = pending.clone();
        let mut byte = [0u8; 1];
        assert_eq!(
            unsafe { libc::fcntl(ends[0], libc::F_SETFL, libc::O_NONBLOCK) },
            0,
            "nonblocking setup"
        );
        let open = std::io::Read::read(&mut reader, &mut byte).unwrap_err();
        assert_eq!(open.kind(), std::io::ErrorKind::WouldBlock);
        drop(pending);
        drop(duplicate);
        assert_eq!(std::io::Read::read(&mut reader, &mut byte).unwrap(), 0);
    }
}

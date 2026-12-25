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
    pub(crate) file: Mutex<File>,
}

static NEXT_HANDLE: AtomicU64 = AtomicU64::new(1);
static FILES: LazyLock<Mutex<HashMap<u64, Arc<OpenFile>>>> = LazyLock::new(|| Mutex::new(HashMap::new()));

pub(crate) fn register(file: File, owner: ProcessId) -> u64 {
    let handle = NEXT_HANDLE.fetch_add(1, Ordering::Relaxed);
    FILES.lock().insert(handle, Arc::new(OpenFile { owner, file: Mutex::new(file) }));
    handle
}

pub(crate) fn get(handle: u64) -> Option<Arc<OpenFile>> {
    FILES.lock().get(&handle).cloned()
}

pub(crate) fn close(handle: u64) -> bool {
    FILES.lock().remove(&handle).is_some()
}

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
        let first = register(open("a"), owner);
        let second = register(open("b"), ProcessId::new(7_002));
        assert!(close(first));
        assert!(!close(first));
        let third = register(open("c"), owner);
        assert!(third > second && third > first);
        close_all_for_pid(owner);
        assert!(get(third).is_none());
        assert!(get(second).is_some());
        assert!(close(second));
    }
}

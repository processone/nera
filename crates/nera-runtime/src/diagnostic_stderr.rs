use std::io::{self, StderrLock};

pub(crate) fn write_diagnostic(render: impl FnOnce(&mut StderrLock<'_>) -> io::Result<()>) {
    let mut stderr = io::stderr().lock();
    // A native executable can inherit the default SIGPIPE action instead of
    // the ignore disposition Rust's main would install.
    #[cfg(unix)]
    let Some(guard) = PipeSignal::protect() else {
        return;
    };
    let result = render(&mut stderr);
    #[cfg(all(unix, not(target_vendor = "apple")))]
    if result.is_err_and(|error| error.kind() == io::ErrorKind::BrokenPipe) {
        guard.consume_generated();
    }
    #[cfg(target_vendor = "apple")]
    drop(guard);
    #[cfg(any(not(unix), target_vendor = "apple"))]
    let _ = result;
}

// Darwin's sys/fcntl.h defines these commands, but libc does not export them.
#[cfg(target_vendor = "apple")]
const F_SETNOSIGPIPE: libc::c_int = 73;
#[cfg(target_vendor = "apple")]
const F_GETNOSIGPIPE: libc::c_int = 74;

#[cfg(target_vendor = "apple")]
struct PipeSignal {
    restore: bool,
}

#[cfg(target_vendor = "apple")]
impl PipeSignal {
    fn protect() -> Option<Self> {
        // Darwin can deliver a pipe signal to a different thread. Instead of
        // changing its process-wide disposition, protect stderr under its lock.
        // SAFETY: fcntl reads and sets a flag on the stderr file descriptor.
        unsafe {
            let saved = libc::fcntl(libc::STDERR_FILENO, F_GETNOSIGPIPE);
            if saved < 0 {
                return None;
            }
            let restore = saved == 0;
            if restore && libc::fcntl(libc::STDERR_FILENO, F_SETNOSIGPIPE, 1) < 0 {
                return None;
            }
            Some(Self { restore })
        }
    }
}

#[cfg(target_vendor = "apple")]
impl Drop for PipeSignal {
    fn drop(&mut self) {
        if self.restore {
            // SAFETY: the stderr lock still guards the descriptor flag change.
            let _ = unsafe { libc::fcntl(libc::STDERR_FILENO, F_SETNOSIGPIPE, 0) };
        }
    }
}

#[cfg(all(unix, not(target_vendor = "apple")))]
struct PipeSignal {
    pipe: libc::sigset_t,
    previous: libc::sigset_t,
    was_pending: bool,
}

#[cfg(all(unix, not(target_vendor = "apple")))]
impl PipeSignal {
    fn protect() -> Option<Self> {
        let mut pipe = std::mem::MaybeUninit::<libc::sigset_t>::uninit();
        let mut previous = std::mem::MaybeUninit::<libc::sigset_t>::uninit();
        // SAFETY: the OS initializes both sets on success; SIGPIPE is valid.
        unsafe {
            if libc::sigemptyset(pipe.as_mut_ptr()) != 0
                || libc::sigaddset(pipe.as_mut_ptr(), libc::SIGPIPE) != 0
                || libc::pthread_sigmask(libc::SIG_BLOCK, pipe.as_ptr(), previous.as_mut_ptr()) != 0
            {
                return None;
            }
            let mut guard = Self {
                pipe: pipe.assume_init(),
                previous: previous.assume_init(),
                was_pending: false,
            };
            guard.was_pending = sigpipe_pending()?;
            Some(guard)
        }
    }

    fn consume_generated(&self) {
        // A pre-existing pending SIGPIPE belongs to the caller. A new one
        // from the failed write is pending on this thread until unblocked.
        if !self.was_pending && sigpipe_pending() == Some(true) {
            let mut received = 0;
            // SAFETY: SIGPIPE is blocked in this thread, and the set is valid.
            let _ = unsafe { libc::sigwait(&self.pipe, &mut received) };
        }
    }
}

#[cfg(all(unix, not(target_vendor = "apple")))]
impl Drop for PipeSignal {
    fn drop(&mut self) {
        // SAFETY: the saved mask was initialized by pthread_sigmask.
        let _ = unsafe {
            libc::pthread_sigmask(libc::SIG_SETMASK, &self.previous, std::ptr::null_mut())
        };
    }
}

#[cfg(all(unix, not(target_vendor = "apple")))]
fn sigpipe_pending() -> Option<bool> {
    let mut pending = std::mem::MaybeUninit::<libc::sigset_t>::uninit();
    // SAFETY: sigpending fills the set on success; sigismember reads it.
    unsafe {
        if libc::sigpending(pending.as_mut_ptr()) != 0 {
            return None;
        }
        match libc::sigismember(pending.as_ptr(), libc::SIGPIPE) {
            0 => Some(false),
            1 => Some(true),
            _ => None,
        }
    }
}

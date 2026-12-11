use std::io::{self, StderrLock};

pub(crate) fn write_diagnostic(render: impl FnOnce(&mut StderrLock<'_>) -> io::Result<()>) {
    let mut stderr = io::stderr().lock();
    #[cfg(unix)]
    {
        // Generated executables do not go through Rust's main, so stderr can
        // raise SIGPIPE before a failed write returns. Keep the mask local to
        // this diagnostic, leaving unrelated I/O and signal handlers alone.
        let Some(signal) = PipeSignal::block() else {
            return;
        };
        if render(&mut stderr).is_err_and(|error| error.kind() == io::ErrorKind::BrokenPipe) {
            signal.consume_generated();
        }
    }
    #[cfg(not(unix))]
    let _ = render(&mut stderr);
}

#[cfg(unix)]
struct PipeSignal {
    pipe: libc::sigset_t,
    previous: libc::sigset_t,
    was_pending: bool,
}

#[cfg(unix)]
impl PipeSignal {
    fn block() -> Option<Self> {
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

#[cfg(unix)]
impl Drop for PipeSignal {
    fn drop(&mut self) {
        // SAFETY: the saved mask was initialized by pthread_sigmask.
        let _ = unsafe {
            libc::pthread_sigmask(libc::SIG_SETMASK, &self.previous, std::ptr::null_mut())
        };
    }
}

#[cfg(unix)]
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

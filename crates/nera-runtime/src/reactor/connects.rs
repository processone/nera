//! Connects in progress, each under a poll token of its own until its stream
//! connects, it fails on every address, its deadline passes or its process
//! exits. A connect has no socket handle until it connects, so it is kept
//! apart from the operations parked on registered sockets.

use std::collections::HashMap;
use std::os::unix::io::AsRawFd;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::Instant;

use mio::unix::SourceFd;
use mio::{Interest, Registry, Token};

use super::PENDING_COUNT;
use crate::process::{IoResult, ProcessId};
use crate::socket::connect::ParkedConnect;

struct Waiting {
    pid: ProcessId,
    parked: ParkedConnect,
    deadline: Option<Instant>,
    /// The stream registered under the connect's token. Holding it keeps its
    /// descriptor open until the registration is dropped: a failed address's
    /// stream closes when the connect starts the next one, which could
    /// otherwise reuse the descriptor's number.
    polled: Option<Arc<mio::net::TcpStream>>,
}

impl Waiting {
    /// Drops the registration, for a connect that leaves the poll.
    fn release(mut self, registry: &Registry) -> (ProcessId, ParkedConnect) {
        if let Some(stream) = self.polled.take() {
            let _ = registry.deregister(&mut SourceFd(&stream.as_raw_fd()));
        }
        (self.pid, self.parked)
    }
}

#[derive(Default)]
pub(super) struct Connects {
    waiting: HashMap<Token, Waiting>,
}

impl Connects {
    /// Takes a connect still in progress and looks at it at once, as it may
    /// have finished since its process started it. Returns the process's
    /// answer when the connect has one.
    pub(super) fn park(
        &mut self,
        registry: &Registry,
        token: Token,
        pid: ProcessId,
        parked: ParkedConnect,
        deadline: Option<Instant>,
    ) -> Option<(ProcessId, IoResult)> {
        PENDING_COUNT.fetch_add(1, Ordering::Relaxed);
        self.waiting.insert(
            token,
            Waiting {
                pid,
                parked,
                deadline,
                polled: None,
            },
        );
        self.serve(registry, token)
    }

    pub(super) fn holds(&self, token: Token) -> bool {
        self.waiting.contains_key(&token)
    }

    /// Looks at the connect under `token`, once parked or when its stream is
    /// ready: it connected, failed and moved on to the next address, or is
    /// still in progress. A new stream is registered under the same token.
    pub(super) fn serve(
        &mut self,
        registry: &Registry,
        token: Token,
    ) -> Option<(ProcessId, IoResult)> {
        let mut waiting = self.waiting.remove(&token)?;
        let result = waiting.parked.attempt();
        let current = match result {
            None => waiting.parked.stream().cloned(),
            Some(_) => None,
        };
        if waiting.polled.as_ref().map(Arc::as_ptr) != current.as_ref().map(Arc::as_ptr) {
            if let Some(old) = waiting.polled.take() {
                let _ = registry.deregister(&mut SourceFd(&old.as_raw_fd()));
            }
            if let Some(stream) = &current {
                // Edge-triggered: a stream that connected or failed before
                // this registration is reported by it.
                if let Err(error) = registry.register(
                    &mut SourceFd(&stream.as_raw_fd()),
                    token,
                    Interest::WRITABLE,
                ) {
                    PENDING_COUNT.fetch_sub(1, Ordering::Relaxed);
                    return Some((waiting.pid, waiting.parked.end(error)));
                }
            }
            waiting.polled = current;
        }
        match result {
            Some(result) => {
                PENDING_COUNT.fetch_sub(1, Ordering::Relaxed);
                Some((waiting.pid, result))
            }
            None => {
                self.waiting.insert(token, waiting);
                None
            }
        }
    }

    /// Ends the connects whose deadline is `now` or earlier, as timed out.
    pub(super) fn expire(
        &mut self,
        registry: &Registry,
        now: Instant,
    ) -> Vec<(ProcessId, IoResult)> {
        let expired: Vec<Token> = self
            .waiting
            .iter()
            .filter(|(_, waiting)| waiting.deadline.is_some_and(|deadline| deadline <= now))
            .map(|(token, _)| *token)
            .collect();
        expired
            .into_iter()
            .map(|token| {
                let waiting = self.waiting.remove(&token).expect("expired connect");
                PENDING_COUNT.fetch_sub(1, Ordering::Relaxed);
                let (pid, parked) = waiting.release(registry);
                (pid, parked.time_out())
            })
            .collect()
    }

    /// Drops the connects of a process that exited, closing their streams.
    pub(super) fn cancel(&mut self, registry: &Registry, pid: ProcessId) {
        let cancelled: Vec<Token> = self
            .waiting
            .iter()
            .filter(|(_, waiting)| waiting.pid == pid)
            .map(|(token, _)| *token)
            .collect();
        for token in cancelled {
            let waiting = self.waiting.remove(&token).expect("cancelled connect");
            PENDING_COUNT.fetch_sub(1, Ordering::Relaxed);
            waiting.release(registry);
        }
    }

    pub(super) fn deadlines(&self) -> impl Iterator<Item = Instant> + '_ {
        self.waiting.values().filter_map(|waiting| waiting.deadline)
    }
}

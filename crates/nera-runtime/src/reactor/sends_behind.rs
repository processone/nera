//! Sends parked behind the operation that holds their descriptor's one
//! registration, in the order they parked.
//!
//! Each waits in the reactor's `pending` map under its own token, never
//! registered with the poll. The first takes the registration when the
//! operation holding it leaves, so the peer gets each send whole and in turn.

use std::collections::{HashMap, VecDeque};

use mio::Token;

use crate::socket::SocketHandle;

#[derive(Default)]
pub(super) struct SendsBehind(HashMap<SocketHandle, VecDeque<Token>>);

impl SendsBehind {
    pub(super) fn any(&self, handle: SocketHandle) -> bool {
        self.0.contains_key(&handle)
    }

    pub(super) fn push(&mut self, handle: SocketHandle, token: Token) {
        self.0.entry(handle).or_default().push_back(token);
    }

    pub(super) fn pop(&mut self, handle: SocketHandle) -> Option<Token> {
        let queue = self.0.get_mut(&handle)?;
        let token = queue.pop_front();
        if queue.is_empty() {
            self.0.remove(&handle);
        }
        token
    }

    /// A send that leaves before its turn: past its deadline, or its process
    /// gone.
    pub(super) fn remove(&mut self, handle: SocketHandle, token: Token) {
        let Some(queue) = self.0.get_mut(&handle) else {
            return;
        };
        queue.retain(|queued| *queued != token);
        if queue.is_empty() {
            self.0.remove(&handle);
        }
    }

    /// The socket closed; its close answers every send still here.
    pub(super) fn clear(&mut self, handle: SocketHandle) {
        self.0.remove(&handle);
    }
}

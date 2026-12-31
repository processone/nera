//! Sends parked behind the operation that holds their descriptor's one
//! registration, in the order they parked, and the receive that waits beside
//! a parked send.
//!
//! Each waits in the reactor's `pending` map under its own token, never
//! registered with the poll. The first send takes the registration when the
//! operation holding it leaves, so the peer gets each send whole and in turn.
//! A receive beside the holding send keeps its wait, as on OTP: the
//! registration listens for reads as well, and the receive takes it once no
//! send is left.

use std::collections::{HashMap, VecDeque};

use mio::Token;

use crate::socket::SocketHandle;

#[derive(Default)]
pub(super) struct SendsBehind {
    queues: HashMap<SocketHandle, VecDeque<Token>>,
    beside: HashMap<SocketHandle, Token>,
}

impl SendsBehind {
    pub(super) fn any(&self, handle: SocketHandle) -> bool {
        self.queues.contains_key(&handle)
    }

    pub(super) fn push(&mut self, handle: SocketHandle, token: Token) {
        self.queues.entry(handle).or_default().push_back(token);
    }

    pub(super) fn pop(&mut self, handle: SocketHandle) -> Option<Token> {
        let queue = self.queues.get_mut(&handle)?;
        let token = queue.pop_front();
        if queue.is_empty() {
            self.queues.remove(&handle);
        }
        token
    }

    /// A send that leaves before its turn: past its deadline, or its process
    /// gone.
    pub(super) fn remove(&mut self, handle: SocketHandle, token: Token) {
        let Some(queue) = self.queues.get_mut(&handle) else { return };
        queue.retain(|queued| *queued != token);
        if queue.is_empty() {
            self.queues.remove(&handle);
        }
    }

    /// The socket closed; its close answers every send still here.
    pub(super) fn clear(&mut self, handle: SocketHandle) {
        self.beside.remove(&handle);
        self.queues.remove(&handle);
    }
}

impl SendsBehind {
    /// The receive waiting beside the send that holds `handle`'s registration.
    pub(super) fn beside(&self, handle: SocketHandle) -> Option<Token> {
        self.beside.get(&handle).copied()
    }

    /// Returns the receive that was beside before, which `token` replaces.
    pub(super) fn set_beside(&mut self, handle: SocketHandle, token: Token) -> Option<Token> {
        self.beside.insert(handle, token)
    }

    /// Takes the receive off its place beside the send, if `token` holds it.
    pub(super) fn take_beside(&mut self, handle: SocketHandle, token: Token) -> bool {
        if self.beside.get(&handle) == Some(&token) {
            self.beside.remove(&handle);
            return true;
        }
        false
    }

    pub(super) fn pop_beside(&mut self, handle: SocketHandle) -> Option<Token> {
        self.beside.remove(&handle)
    }
}

//! Sends parked behind the operation that holds their descriptor's one
//! registration, in the order they parked, and the receive that waits beside
//! a parked send.
//!
//! A queued send never registers with the poll. The first is served under the
//! descriptor's registration when the operation holding it leaves, so the
//! peer gets each send in the order they parked. Queued sends are indexed by
//! token, by process and by deadline, so a send that leaves before its turn (a
//! deadline, an exit) is found and removed through the index rather than by
//! scanning the queue. An exit still scans the reactor's other pending waits
//! and active readers once. A receive beside the holding send keeps its wait,
//! as on OTP: the registration listens for reads as well, and the receive
//! becomes the holder once no send is left.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::time::Instant;

use mio::Token;

use super::PendingOp;
use crate::process::ProcessId;
use crate::socket::SocketHandle;

#[derive(Default)]
pub(super) struct SendsBehind {
    next_turn: u64,
    /// Each socket's queue: arrival turn to token.
    queues: HashMap<SocketHandle, BTreeMap<u64, Token>>,
    queued: HashMap<Token, Queued>,
    by_pid: HashMap<ProcessId, HashSet<Token>>,
    deadlines: BTreeSet<(Instant, Token)>,
    beside: HashMap<SocketHandle, Token>,
}

struct Queued {
    handle: SocketHandle,
    turn: u64,
    op: PendingOp,
}

impl SendsBehind {
    pub(super) fn any(&self, handle: SocketHandle) -> bool {
        self.queues.contains_key(&handle)
    }

    pub(super) fn push(&mut self, handle: SocketHandle, token: Token, op: PendingOp) {
        let turn = self.next_turn;
        self.next_turn += 1;
        self.queues.entry(handle).or_default().insert(turn, token);
        self.by_pid.entry(op.pid()).or_default().insert(token);
        if let Some(deadline) = op.deadline() {
            self.deadlines.insert((deadline, token));
        }
        self.queued.insert(token, Queued { handle, turn, op });
    }

    /// The first send in `handle`'s queue.
    pub(super) fn pop(&mut self, handle: SocketHandle) -> Option<(Token, PendingOp)> {
        let token = *self.queues.get(&handle)?.values().next()?;
        self.remove(token).map(|op| (token, op))
    }

    /// A send that leaves before its turn: past its deadline, or its process
    /// gone.
    pub(super) fn remove(&mut self, token: Token) -> Option<PendingOp> {
        let Queued { handle, turn, op } = self.queued.remove(&token)?;
        if let Some(queue) = self.queues.get_mut(&handle) {
            queue.remove(&turn);
            if queue.is_empty() {
                self.queues.remove(&handle);
            }
        }
        if let Some(tokens) = self.by_pid.get_mut(&op.pid()) {
            tokens.remove(&token);
            if tokens.is_empty() {
                self.by_pid.remove(&op.pid());
            }
        }
        if let Some(deadline) = op.deadline() {
            self.deadlines.remove(&(deadline, token));
        }
        Some(op)
    }

    /// Every send `pid` has queued, on any socket.
    pub(super) fn take_pid(&mut self, pid: ProcessId) -> Vec<PendingOp> {
        let tokens: Vec<Token> = self
            .by_pid
            .get(&pid)
            .into_iter()
            .flatten()
            .copied()
            .collect();
        tokens
            .into_iter()
            .filter_map(|token| self.remove(token))
            .collect()
    }

    /// The sends whose deadline is `now` or earlier.
    pub(super) fn take_due(&mut self, now: Instant) -> Vec<PendingOp> {
        let due: Vec<Token> = self
            .deadlines
            .iter()
            .take_while(|(deadline, _)| *deadline <= now)
            .map(|(_, token)| *token)
            .collect();
        due.into_iter()
            .filter_map(|token| self.remove(token))
            .collect()
    }

    pub(super) fn first_deadline(&self) -> Option<Instant> {
        self.deadlines.first().map(|(deadline, _)| *deadline)
    }

    /// The socket closed; its close answers every send still queued.
    pub(super) fn take_handle(&mut self, handle: SocketHandle) -> Vec<PendingOp> {
        // The receive beside them is answered with the rest of the socket's
        // waits; its place goes with the sends so closes leave no entry.
        self.beside.remove(&handle);
        let tokens: Vec<Token> = self
            .queues
            .get(&handle)
            .into_iter()
            .flat_map(BTreeMap::values)
            .copied()
            .collect();
        tokens
            .into_iter()
            .filter_map(|token| self.remove(token))
            .collect()
    }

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

#[cfg(test)]
mod tests {
    use super::*;

    fn socket(index: u64) -> SocketHandle {
        SocketHandle::try_from_raw((1 << 32) | index).expect("a well-formed handle")
    }

    fn queued_op(pid: u64, handle: SocketHandle) -> PendingOp {
        PendingOp::Accept {
            pid: ProcessId::new(pid),
            listener_handle: handle,
        }
    }

    fn order(queue: &mut SendsBehind, handle: SocketHandle) -> Vec<u64> {
        std::iter::from_fn(|| queue.pop(handle))
            .map(|(token, _)| token.0 as u64)
            .collect()
    }

    // Goal (review of the parked-send change): queued sends leave by token or
    // by process through the index, and the rest keep their arrival order
    // whatever their tokens are; another socket's queue is untouched.
    #[test]
    fn a_queued_send_leaves_by_exit_and_the_rest_keep_their_arrival_order() {
        let (busy, quiet) = (socket(1), socket(2));
        let mut queue = SendsBehind::default();
        for (token, pid) in [(40, 1), (7, 2), (91, 3), (13, 2), (55, 4)] {
            queue.push(busy, Token(token), queued_op(pid, busy));
        }
        queue.push(quiet, Token(3), queued_op(2, quiet));

        let left = queue.take_pid(ProcessId::new(2));
        let on = |handle| {
            left.iter()
                .filter(|op| op.socket_handle() == handle)
                .count()
        };
        assert_eq!(
            (left.len(), on(busy), on(quiet)),
            (3, 2, 1),
            "the exiting process's queued sends, on both sockets"
        );
        assert_eq!(
            order(&mut queue, busy),
            vec![40, 91, 55],
            "arrival order, not token order"
        );
        assert!(!queue.any(busy) && !queue.any(quiet));
    }

    // Goal: the same, for one send taken out by its token while others wait.
    #[test]
    fn a_queued_send_taken_out_by_token_leaves_the_others_in_order() {
        let handle = socket(1);
        let mut queue = SendsBehind::default();
        for (token, pid) in [(90, 1), (20, 2), (50, 3)] {
            queue.push(handle, Token(token), queued_op(pid, handle));
        }
        assert!(queue.remove(Token(20)).is_some() && queue.remove(Token(20)).is_none());
        assert_eq!(order(&mut queue, handle), vec![90, 50]);
    }
}

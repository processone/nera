//! Operating-system child processes used by Erlang ports.
//!
//! Process setup, waiting, and pipe ownership are shared by native backends.
//! The Erlang-facing registry and message delivery own the child after spawn.

use shared_child::SharedChild;
use std::io;
use std::process::{ChildStdin, Command, ExitStatus, Stdio};
use std::sync::Arc;

pub(crate) struct PortChild {
    child: Arc<SharedChild>,
}

impl PortChild {
    pub(crate) fn spawn(
        command: &mut Command,
        merge_stderr: bool,
    ) -> io::Result<(Self, ChildStdin, Box<dyn Read + Send>)> {
        command.stdin(Stdio::piped());
        let merged = if merge_stderr {
            let (reader, writer) = os_pipe::pipe()?;
            command
                .stdout(Stdio::from(writer.try_clone()?))
                .stderr(Stdio::from(writer));
            Some(reader)
        } else {
            command.stdout(Stdio::piped());
            None
        };
        let child = Arc::new(SharedChild::spawn(command)?);
        let stdout: Option<Box<dyn Read + Send>> = match merged {
            Some(reader) => Some(Box::new(reader)),
            None => child
                .take_stdout()
                .map(|stdout| Box::new(stdout) as Box<dyn Read + Send>),
        };
        match (child.take_stdin(), stdout) {
            (Some(stdin), Some(stdout)) => Ok((Self { child }, stdin, stdout)),
            _ => {
                match child.kill() {
                    Ok(()) => {}
                    Err(error) if error.kind() == io::ErrorKind::InvalidInput => {}
                    Err(error) => return Err(error),
                }
                child.wait()?;
                Err(io::Error::other("missing port pipe"))
            }
        }
    }

    pub(crate) fn id(&self) -> u32 {
        self.child.id()
    }

    pub(crate) fn wait(&self) -> io::Result<ExitStatus> {
        self.child.wait()
    }

    pub(crate) fn kill(&self) -> io::Result<()> {
        match self.child.kill() {
            Err(error) if error.kind() == io::ErrorKind::InvalidInput => Ok(()),
            result => result,
        }
    }
}

use crate::atom_table::global_atom_table;
use crate::heap::FragmentHeap;
use crate::message::MessageFragment;
use crate::process::ProcessId;
use crate::term::{ErlTerm, SMALL_INT_MAX};
use std::collections::HashMap;
use std::io::{Read, Write};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{mpsc, Mutex, OnceLock};

pub(crate) struct PortEntry {
    pub(crate) id: u64,
    pub(crate) owner: ProcessId,
    pub(crate) name: String,
    pub(crate) child: PortChild,
    pub(crate) binary: bool,
    pub(crate) exit_status: bool,
    pub(crate) input_bytes: AtomicU64,
    pub(crate) output_bytes: AtomicU64,
    pub(crate) queued_bytes: AtomicU64,
    active: AtomicBool,
    input: Mutex<Option<mpsc::Sender<Vec<u8>>>>,
}

static PORTS: OnceLock<Mutex<HashMap<u64, Arc<PortEntry>>>> = OnceLock::new();
static NEXT_ID: AtomicU64 = AtomicU64::new(1);

fn ports() -> &'static Mutex<HashMap<u64, Arc<PortEntry>>> {
    PORTS.get_or_init(|| Mutex::new(HashMap::new()))
}

pub(crate) fn get(id: u64) -> Option<Arc<PortEntry>> {
    ports().lock().unwrap().get(&id).cloned()
}

pub(crate) fn all() -> Vec<u64> {
    ports().lock().unwrap().keys().copied().collect()
}

impl PortEntry {
    pub(crate) fn command(&self, bytes: Vec<u8>) -> bool {
        if !self.active.load(Ordering::Acquire) {
            return false;
        }
        let count = bytes.len() as u64;
        self.queued_bytes.fetch_add(count, Ordering::Relaxed);
        let sent = self
            .input
            .lock()
            .unwrap()
            .as_ref()
            .is_some_and(|sender| sender.send(bytes).is_ok());
        if !sent {
            self.queued_bytes.fetch_sub(count, Ordering::Relaxed);
        }
        sent
    }

    pub(crate) fn close(&self) -> io::Result<bool> {
        if !self.active.swap(false, Ordering::AcqRel) {
            return Ok(false);
        }
        ports().lock().unwrap().remove(&self.id);
        self.input.lock().unwrap().take();
        deliver_exit(self);
        Ok(true)
    }
}

pub(crate) fn cleanup_owner(owner: ProcessId) {
    let owned: Vec<_> = ports()
        .lock()
        .unwrap()
        .values()
        .filter(|port| port.owner == owner)
        .cloned()
        .collect();
    for port in owned {
        if let Err(error) = port.close() {
            eprintln!("failed to close a process port: {error}");
        }
    }
}

fn deliver_exit(port: &PortEntry) {
    let Some(scheduler) = crate::scheduler::global_scheduler() else {
        return;
    };
    let Some(dest) = scheduler
        .process_table
        .get(&port.owner)
        .map(|item| item.clone())
    else {
        return;
    };
    let mut heap = FragmentHeap::new();
    let atoms = global_atom_table();
    let root = heap.alloc_tuple(&[
        ErlTerm::atom(atoms.intern("EXIT")),
        ErlTerm::port(port.id),
        ErlTerm::atom(atoms.intern("normal")),
    ]);
    let message = unsafe { MessageFragment::from_owned_heap(heap, root) };
    dest.inbox.push(MessageFragment::ExitSignal {
        message: Box::new(message),
        normal_self_exit: false,
    });
    if dest.try_wake() {
        scheduler.runnable_count.fetch_add(1, Ordering::AcqRel);
        scheduler.dispatch_to_worker(dest);
    }
}

fn deliver(
    port: &PortEntry,
    kind: &str,
    data: Option<&[u8]>,
    number: Option<i64>,
    require_live: bool,
) {
    if require_live && !port.active.load(Ordering::Acquire) {
        return;
    }
    let Some(scheduler) = crate::scheduler::global_scheduler() else {
        return;
    };
    let Some(dest) = scheduler
        .process_table
        .get(&port.owner)
        .map(|item| item.clone())
    else {
        return;
    };
    let mut heap = FragmentHeap::new();
    let value = if let Some(bytes) = data {
        if port.binary {
            heap.alloc_binary_auto(bytes)
        } else {
            let chars: Vec<_> = bytes
                .iter()
                .map(|&byte| ErlTerm::small_int(i64::from(byte)))
                .collect();
            heap.alloc_list_from_slice(&chars)
        }
    } else {
        ErlTerm::small_int(number.unwrap_or(0))
    };
    let inner = heap.alloc_tuple(&[ErlTerm::atom(global_atom_table().intern(kind)), value]);
    let root = heap.alloc_tuple(&[ErlTerm::port(port.id), inner]);
    let fragment = unsafe { MessageFragment::from_owned_heap(heap, root) };
    dest.inbox.push(fragment);
    if dest.try_wake() {
        scheduler.runnable_count.fetch_add(1, Ordering::AcqRel);
        scheduler.dispatch_to_worker(dest);
    }
}

pub(crate) fn spawn(
    command: &mut Command,
    name: String,
    owner: ProcessId,
    binary: bool,
    exit_status: bool,
    merge_stderr: bool,
) -> io::Result<Arc<PortEntry>> {
    let id = NEXT_ID
        .try_update(Ordering::Relaxed, Ordering::Relaxed, |id| {
            (id < SMALL_INT_MAX as u64).then_some(id + 1)
        })
        .map_err(|_| io::Error::other("port identifiers exhausted"))?;
    let (child, mut stdin, mut stdout) = PortChild::spawn(command, merge_stderr)?;
    let (sender, receiver) = mpsc::channel::<Vec<u8>>();
    let port = Arc::new(PortEntry {
        id,
        owner,
        name,
        child,
        binary,
        exit_status,
        input_bytes: AtomicU64::new(0),
        output_bytes: AtomicU64::new(0),
        queued_bytes: AtomicU64::new(0),
        active: AtomicBool::new(true),
        input: Mutex::new(Some(sender)),
    });
    ports().lock().unwrap().insert(id, port.clone());
    let writer = port.clone();
    if let Err(error) = std::thread::Builder::new()
        .name("nera-port-write".into())
        .spawn(move || {
            for bytes in &receiver {
                let mut remaining = bytes.as_slice();
                while !remaining.is_empty() {
                    match stdin.write(remaining) {
                        Ok(0) => break,
                        Ok(written) => {
                            writer
                                .queued_bytes
                                .fetch_sub(written as u64, Ordering::Relaxed);
                            writer
                                .output_bytes
                                .fetch_add(written as u64, Ordering::Relaxed);
                            remaining = &remaining[written..];
                        }
                        Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                        Err(error) => {
                            if error.kind() != io::ErrorKind::BrokenPipe {
                                eprintln!("failed to write to a process port: {error}");
                            }
                            break;
                        }
                    }
                }
                if !remaining.is_empty() {
                    let mut input = writer.input.lock().unwrap();
                    input.take();
                    writer
                        .queued_bytes
                        .fetch_sub(remaining.len() as u64, Ordering::Relaxed);
                    for pending in receiver.try_iter() {
                        writer
                            .queued_bytes
                            .fetch_sub(pending.len() as u64, Ordering::Relaxed);
                    }
                    break;
                }
            }
        })
    {
        port.child.kill()?;
        port.close()?;
        port.child.wait()?;
        return Err(error);
    }
    let reader = port.clone();
    if let Err(error) = std::thread::Builder::new()
        .name("nera-port-read".into())
        .spawn(move || {
            let mut bytes = [0u8; 8192];
            loop {
                match stdout.read(&mut bytes) {
                    Ok(0) => break,
                    Ok(count) => {
                        if !reader.active.load(Ordering::Acquire) {
                            break;
                        }
                        reader
                            .input_bytes
                            .fetch_add(count as u64, Ordering::Relaxed);
                        deliver(&reader, "data", Some(&bytes[..count]), None, true);
                    }
                    Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                    Err(error) => {
                        if reader.active.load(Ordering::Acquire) {
                            eprintln!("failed to read from a process port: {error}");
                        }
                        drop(stdout);
                        match reader.close() {
                            Ok(_) => {
                                if let Err(wait_error) = reader.child.wait() {
                                    eprintln!("failed to wait for a process port: {wait_error}");
                                }
                            }
                            Err(close_error) => {
                                eprintln!("failed to close a process port: {close_error}")
                            }
                        }
                        return;
                    }
                }
            }
            drop(stdout);
            let status = reader.child.wait();
            if reader.active.swap(false, Ordering::AcqRel) {
                ports().lock().unwrap().remove(&reader.id);
                reader.input.lock().unwrap().take();
                match status {
                    Ok(status) if reader.exit_status => {
                        #[cfg(unix)]
                        let code = {
                            use std::os::unix::process::ExitStatusExt;
                            status
                                .code()
                                .unwrap_or_else(|| 128 + status.signal().unwrap_or(0))
                        };
                        #[cfg(not(unix))]
                        let code = status.code().unwrap_or(1);
                        deliver(&reader, "exit_status", None, Some(i64::from(code)), false);
                    }
                    Ok(_) => {}
                    Err(error) => eprintln!("failed to wait for a process port: {error}"),
                }
                deliver_exit(&reader);
            }
        })
    {
        port.child.kill()?;
        port.close()?;
        port.child.wait()?;
        return Err(error);
    }
    Ok(port)
}

# Passive TCP echo gate

The only Gate 1 service is [`echo_server.erl`](echo_server.erl): one stateless
raw binary TCP listener, with explicit passive reads and no external application
dependencies or timed `gen_server` calls. It listens on port 4000. Run it only
in a disposable network namespace for this check; the example does not limit
its bind address to loopback. This baseline does not qualify Nera for deployment.

## Check the echo service

Use Linux x86-64, Python 3.11 or later, `unshare`, `ip`, and Erlang/OTP
**27.3.4.6** with **ERTS 15.2.7.4**. Use OTP's default `inet` TCP backend; the
probe clears inherited `ERL_*` settings and checks that a default `gen_tcp`
listener is a port. Use a single checked-out revision and build the native
runtime before the compiler. Record the revision and the runtime archive hash
alongside the probe output.

```sh
git rev-parse HEAD
cargo build --release --locked -p nera-runtime
cargo build --release --locked -p nera
sha256sum target/release/libnera_runtime.a
python3 examples/check_echo_gate.py --nera target/release/nera
```

The probe creates a private network namespace with only loopback, and runs its
builds and listeners under a single 90-second deadline. It compiles one snapshot
of the example with both engines and prints its SHA-256 and the compiler and
service artifact hashes. It checks ordered binary replies across four writes on
one stream, eight open clients with distinct payloads, and an idle connection
that resumes after another client completes an echo. The fragmented and
concurrent payloads distinguish positions so stale or reordered blocks cannot
match solely because they have the same length. It checks EOF with no extra
bytes after clean half-closes. TCP does not preserve write boundaries; the test
does not require the server to read a given number of segments.

The acceptor transfers each accepted socket to a separate owner before its
worker starts reading it. It waits for the server to admit that worker before
accepting another socket. The owner closes the socket when the worker finishes
and aborts pending output if the worker dies. An expired finite receive is not
terminal; the service itself waits indefinitely when idle.

Each fault batch starts a fresh listener and keeps one healthy connection
open throughout. The client checks all 100 replies, then reads EOF for each
half-close or closes abortively using zero-linger for each reset. The probe
counts `socket:[…]` entries under the listener process's `/proc/<pid>/fd`
before the batch and one second after the last fault client closes. Absolute
counts can differ between engines; the delta must be zero on both. The probe
then verifies another echo on the healthy connection and on a newly accepted
one. Each engine must print `echo_gate_complete`.

The `--nera-reset-delta 100` override is only for reproducing the descriptor
leak with the old service, not for passing this check.

The initial Linux x86-64 run (WSL2, Nera runtime/compiler from
`b87ab00af55a2c37d76a1ffd6aa540892a2ed1e2`) measured:

| Batch | Nera socket FDs | BEAM socket FDs |
| --- | ---: | ---: |
| 100 half-closes | 1 → 1 | 2 → 2 |
| 100 resets | 1 → 101 | 2 → 2 |

Reuse [`tcp_recv_fin`](../tests/tcp_recv_fin.erl) and
[`tcp_recv_timeout`](../tests/tcp_recv_timeout.erl) inside the same kind of
namespace. Run `test/0` on both engines (compile the native tests with
`nera build … -e MODULE:test`). Require `tcp_recv_fin_ok` and `recv_timeout_ok`,
not just process exit. The FIN fixture checks queued and waiting reads; the
timeout fixture checks finite deadlines and that the connection remains usable.

## Check worker loss, local stop and restart

Run the same gate with the lifecycle fault cases enabled:

```sh
python3 examples/check_echo_gate.py --nera target/release/nera --lifecycle-trials 100
python3 examples/check_echo_gate.py --nera target/release/nera --lifecycle-trials 100 --schedulers 1
```

Run `echo_server:start/0` in a dedicated local Erlang process. Send
`echo_server:stop(ServerPid)` from another process in the same VM; `stop/1`
requests stop asynchronously. Monitor the server process to observe normal
completion. There is no network control protocol.

Accepted sockets have a separate owner that can abort a stalled connection if
its worker or the server dies. During normal operation, passive reads stay
parked without polling. A local stop closes the listener and wakes idle reads
that have not admitted output. All other workers share one 200 ms deadline.
During stop only, a worker discards unadmitted input without echoing it. The
service closes after peer FIN or a 50 ms quiet period rather than requiring the
peer to half-close. Every accepted socket uses the same graceful close path.
The socket owner runs the forced cutoff independently of the server and of any
graceful close still waiting for the driver. Peer resets and forced worker exits
are not successful drains.

The lifecycle driver uses only its disposable working directory for test
commands. It kills workers during a pending receive and a pending send, checks
that the original healthy client and a new connection still echo exactly, and
checks for retained socket descriptors. A separate client applies TCP
backpressure while an idle worker and the acceptor are waiting. The reader
resumes after local stop and checks every admitted byte and clean EOF without
sending FIN. Two cases check admitted output after the worker returns to
reading, with and without unadmitted input. Further cases check the measured
cutoff of a stalled send, a worker killed during drain, and peer resets during
both a send and a parked read. On BEAM only, it also measures queued inet driver
output with a parked reader and checks the same cutoff with the server running
and again with the server suspended. A second fault pauses the owner across
cutoff with a graceful-close request already queued. Another probe pauses
server admission and checks that only one accepted descriptor is held. The
driver counts worker events from the stop notification through the monitored
server exit and requires zero. That application check is independent of the
probe's TCP result: refusal and reset from `connect()` are counted separately.
If `connect()` succeeds, the probe attempts to send a distinct payload and
requires EOF or reset without receiving any data. After either stop or a
separate crash, the driver tries to rebind before polling
socket counts. The driver records whether the first bind was busy, requires a
bind within 150 ms, and verifies an exact echo. The crash probe checks descriptor
recovery while the stalled peer is still open. Each engine must print
`echo_lifecycle_complete`.

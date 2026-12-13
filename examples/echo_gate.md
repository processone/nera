# Passive TCP echo reset cleanup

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

The acceptor transfers each accepted socket to a worker before the worker
starts reading it. The worker closes the socket on terminal receive or send
results. An expired finite receive is not terminal; the service itself waits
indefinitely when idle.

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

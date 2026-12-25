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

## Reliability gate: differential fuzz and 24-hour soak

Gate 1 shows that the example works on chosen sequences. This gate looks for what
those sequences miss: rare TCP races and slow leaks. It runs the same
[`echo_server.erl`](echo_server.erl) on OTP's default `inet` backend (BEAM) and on
Nera, and compares them. It needs Linux x86-64, Python 3.11 or later, `unshare`,
`ip`, `tc` with the `sch_netem` module, Erlang/OTP **27.3.4.6** with **ERTS
15.2.7.4**, and the same pinned native compiler as Gate 1. The two scripts import
helpers from `check_echo_gate.py` and `check_echo_lifecycle.py` and do not change
them, so Gate 1's pinned input hashes stay valid. A host restart, guest pause or
clock jump voids a soak: restart it from hour 0.

Each engine runs in its own user and network namespace with only loopback. Build
the runtime and compiler as for Gate 1, then:

```sh
python3 examples/check_echo_fuzz.py --nera target/release/nera --planted-bugs \
    --seeds 12000 --corpus wire --schedulers 4 --jobs 2 --out fuzz-out
python3 examples/check_echo_soak.py run --engine beam --nera target/release/nera --out soak-out
python3 examples/check_echo_soak.py run --engine nera --nera target/release/nera --out soak-out
python3 examples/check_echo_soak.py check --engine beam --out soak-out --fuzz-summary fuzz-out/fuzz-summary.json
python3 examples/check_echo_soak.py check --engine nera --out soak-out --fuzz-summary fuzz-out/fuzz-summary.json
```

Run the tests of the checker itself with
`python3 -m unittest discover -s examples -p 'test_echo_*.py'`.

### Differential fuzz (`check_echo_fuzz.py`)

A seed fixes a scenario, so a failing seed reproduces. Two corpora exist:

- **Wire** (`--corpus wire`): 1 to 16 clients of up to 40 steps. Payloads are 0, 1,
  2 to 16, 1,263, 4,095 to 4,097 and 8,448 bytes, and 64 KiB, 256 KiB and 1 MiB.
  They are position-indexed and include `0x00`, `0xff` and CRLF. Steps send whole,
  1-byte or random fragments with `TCP_NODELAY` and 0 to 50 ms gaps, half-close at
  any point, reset with zero linger before, during or after an echo, read slowly
  with a 4 KiB receive buffer, idle for up to 1 s, send one urgent byte, and open
  connect storms of 50 to 500 within 100 ms.
- **Lifecycle** (`--corpus lifecycle`): the Gate 1 lifecycle fixture connects
  clients, then stops the server, crashes it, or kills a worker at a random step
  and restarts it on the same port.

On 20% of seeds `tc` adds netem to loopback (0 to 2% loss, 0 to 20 ms delay with
jitter, reordering). On 5% the service runs with a 64-descriptor limit.

For each client the harness records the bytes returned and the ending: EOF, reset,
refused, or no progress for 5 s. For the service it records whether it is up, its
socket count 1 s after the scenario and sockets in `CLOSE_WAIT`.

Rules checked on each engine alone:

| Rule | Meaning |
| --- | --- |
| `exact_prefix` | Bytes returned are an exact prefix of the bytes sent. |
| `half_close_complete` | Without faults, a half-closed client gets every byte, then EOF. |
| `no_stall` | No client waits 5 s without progress while the service is up. |
| `sockets_baseline` | Sockets return to the baseline at 1 s, with no `CLOSE_WAIT`. |
| `service_up` | The service stays up unless the scenario stopped, crashed or starved it. |
| `harness_error` | An engine's worker produced a reading for the seed. |

Four allowances keep a rule from failing on what the network stack does, not the service:

- **Urgent bytes.** A lone urgent byte stays out of the stream. A second urgent send makes Linux turn
  the earlier one into a normal byte, which the service echoes. A client that sent `n` urgent bytes
  may therefore get up to `n - 1` extra `U` bytes anywhere in its echo. `exact_prefix`,
  `half_close_complete` and the outcome's byte completeness count only the stream bytes.
- **Lost resets.** With netem loss, a client's zero-linger reset can be lost, and the service then
  keeps that connection open. Each resetting client may leave one extra socket at the 1 s check.
- **Harness errors.** When an engine's worker fails on a seed (for example its fixture misses the boot
  deadline of 30 s, which is separate from Gate 1's 3 s marker wait), the seed counts as that engine's
  `harness_error` miss. The run continues and still writes its summary. The seed is not compared.

- **Accept emfile.** In the 64-descriptor storm, either service may exit on its own with accept
  `emfile`, and which clients it had served by then is a race. A seed where either engine's service
  exits this way is marked not comparable: it is not compared and cannot be a confirmed difference
  (seeds 7375 and 7544 on `a5a3edf`). It is listed in the summary as `not_comparable` and in the
  verdict as a `NOTE`, never as a failure; each engine's own rules still apply to it.

The harness builds both engines from a run-time scratch copy of `echo_server.erl` with a listen
backlog of 1,024 and leaves the pinned file alone; OTP's default backlog of 5 loses connections in
a connect storm.

A rule that BEAM fails is a problem in the harness, not in Nera, and is reported as
such. Rule failures are not differences.

Differential rule: when the two engines show different outcomes for a seed, the
seed reruns 20 more times on each engine. A difference counts only if one engine
shows an outcome significantly more often than the other in the 21 runs (one-sided Fisher exact test,
p below 0.01), so an outcome that both engines can show rarely is not a difference, while one that
only one engine shows in at least 7 of 21 runs is. An outcome is a client
ending with its byte completeness, or a service state; a client that reset or closed
itself keeps no byte count, because how much of its echo arrived first is timing.
A service stop that directly follows a reset, ignoring steps that found their client already gone, reads `drained` or `peer_reset` depending on whether
the worker's reset exit is handled before the stop; both are one outcome, and every other stop
reason stays distinct.
A confirmed difference is shrunk by removing clients, steps and bytes while it still
reproduces in 3 of 5 runs, saved as `divergence-<corpus>-<seed>.json` with the
seed, the minimal script and both traces, and stops the run. `--keep-going` is for
rehearsals: it continues, and shrinks only the first difference of each shape.

`--planted-bugs` builds three scratch copies of `echo_server.erl` with both
engines and requires each to break a per-engine rule within the first 2,000 wire
seeds on both engines: the 4,096th byte of a connection's stream dropped, no close after
a peer reset, and no close after a client's half-close. BEAM closes a connection by itself
when the peer closes or resets it, so the two no-close copies also set `{exit_on_close, false}`;
without that BEAM could not leak, and the byte-drop counts stream bytes because the size of one
read differs by engine and timing.

The run prints one `PASS` or `FAIL` line per rule and engine, then `fuzz_complete`.
`fuzz-summary.json` holds the totals the soak checker reads.

### Soak (`check_echo_soak.py`)

`run` starts two lanes for one engine, each in its own namespace, with a soft
descriptor limit of 65,536 on service and clients. The **service lane** keeps one
service process up for the whole soak with:

- 32 steady connections, each echoing a payload every 0.5 to 1.5 s and checked for
  every byte;
- 100 new connections per second: 75% half-close after 1 to 3 payloads, 15% reset
  mid-exchange (a third during a 256 KiB echo), 5% connect then close, 5% slow
  readers taking 1 MiB at 64 KiB/s;
- a burst of 1,000 connections every 15 minutes, opened over 10 s, each echoing
  64 KiB in 4 KiB writes, held 30 s, then half-closed;
- a 5-minute window of 1% loss and 10 ms delay every hour;
- a quiet check every 30 minutes: new churn stops, in-flight clients finish (at most
  30 s), then 1 s later the lane counts sockets. Netem windows never overlap quiet
  checks.

The **restart lane** runs the lifecycle fixture, one OS process for the whole soak,
and each minute applies one fault in rotation: stop, crash, or worker kill. After
a stop or crash the service must bind the same port within 150 ms and echo exactly.
After a worker kill the other client must still echo and sockets must return to
baseline within 1 s.

Both lanes sample every 10 s: RSS, PSS, peak RSS, threads, descriptors by kind, TCP
states in the namespace, free guest memory and load. The service's output (about
17 million lines a day) is drained into counters, and unusual lines are kept in
`service-unusual.log`, on the disk of `--out`, not on tmpfs.

`--hour-seconds` compresses the soak for rehearsals. Every interval scales with
it; connection counts do not. With `--hours 12 --hour-seconds 150` a soak takes 30
minutes. A compressed memory trend is per compressed hour, so a rehearsal
exercises the rule but does not prove the 24-hour limit.

`check` prints one `PASS` or `FAIL` line per rule and engine, then `soak_complete`.
Missing evidence is a failure.

| Rule | Limit |
| --- | --- |
| `wrong_bytes` | 0 wrong reply bytes. |
| `hangs` | No reply 10 s late, and all 32 steady connections alive at the end. |
| `crashes` | The service lane never exits and the fixture exits only when told. |
| `sockets` | At each quiet check, exactly 33 sockets on the service port (the listener and 32), none in `CLOSE_WAIT`. |
| `memory` | Resident memory trend of at most 0.5 MiB per hour over hours 2 to 24, and a last-4-hour peak of at most 110% of the peak over hours 2 to 6. |
| `restarts` | Every stop and crash rebinds within 150 ms with an exact echo. |
| `fuzz_differences` | 0 confirmed fuzz differences. |

BEAM must pass the same rules. If it fails one, the rule is reported as faulty.

### What the WSL2 rehearsal showed

The harness was rehearsed on a WSL2 Linux x86-64 host before any gate run. These are
observations to expect, not results of the gate:

- `echo_server.erl` listens with OTP's default backlog. On BEAM, many clients connecting
  at once under netem delay can lose the first byte of a connection or leave a socket
  open. Raising the backlog to 1024 in a scratch copy removed it, and the harness now builds
  both engines from such a copy.
- Stopping the service right after a peer reset reported `peer_reset` on BEAM and `drained`
  on Nera. Nera's local close hid the pending `econnreset` behind `closed`; it now keeps
  the reset, so the two engines should agree.
- Under load on the same host, about 3% of same-port rebinds took longer than 150 ms on
  both engines, so the `restarts` rule needs a quiet host to pass.

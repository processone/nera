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

Five allowances keep a rule from failing on what the network stack does, not the service:

- **Urgent bytes.** A lone urgent byte stays out of the stream. A second urgent send makes Linux turn
  the earlier one into a normal byte, which the service echoes. A client that sent `n` urgent bytes
  may therefore get up to `n - 1` extra `U` bytes anywhere in its echo. `exact_prefix`,
  `half_close_complete` and the outcome's byte completeness count only the stream bytes.
- **Lost resets.** With netem loss, a client's zero-linger reset can be lost, and TCP never resends
  a reset, so the service keeps that connection open. In the wire corpus each resetting client may
  leave one extra socket at the 1 s check. In the lifecycle corpus a reset counts as lost only when
  the service's end of that connection is still `ESTABLISHED` and the client's end is gone; the
  service then keeps one extra socket until it stops or crashes. A socket the service still holds
  after a reset that arrived fails `sockets_baseline`.
- **TCP recovery.** With netem loss, TCP resends a dropped SYN, SYN-ACK, handshake ACK, segment or
  FIN only after its retransmission timeout: 1 s at first, 3 s once a handshake packet was resent,
  doubling at each resend. The harness then waits up to 10 s for that recovery: a wire client that
  gets no echo bytes for 10 s, not 5 s, is a `no_stall` miss. A connection whose own handshake was
  resent starts on the 3 s timer, so its first dropped segment waits 3 s, then 6 s. Before the wire
  socket check, the harness waits until the service's kernel has acknowledged every client's FIN. In
  the lifecycle corpus, connect and every client read get 10 s, and Gate 1's 3 s wait for the worker
  marker starts once the service's end has left `SYN_RECV`. Without loss every wait keeps its usual
  limit.

  Each engine runs in its own network namespace for a whole campaign, and Linux caches the round trip
  of every destination in a namespace. A resent handshake measures a round trip of about 1 s, and the
  cache would give every later connection to 127.0.0.1 a first timer of 3 times that value, several
  seconds instead of about 0.2 s, so one lossy handshake would make later seeds look stalled. The
  harness sets `net.ipv4.tcp_no_metrics_save=1` in each engine namespace before the engine starts,
  in the fuzz and soak harnesses. When a wire client does stall, the miss records both TCP ends (state,
  send and receive queues, timer, rto, backoff and rtt, from `ss -tinoem` and `/proc/net/tcp`) and
  whether the missing bytes arrive within 30 s. Missing bytes still unread in the service's socket with
  nothing in flight are an engine fault.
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

The lifecycle corpus, and the soak's restart lane that shares its build, run the fixture with a
further copy that also sets `{exit_on_close, false}`. Each lifecycle step that ends a connection
waits for the service's socket count to drop before the next step. BEAM's default closes the socket
in its driver as soon as the worker's receive fails, before the server has handled the worker's
exit, so a later stop could still overtake that exit and read `peer_reset` (lifecycle seeds 867,
936 and 1947 on `dfc30fe`, with a step between the reset and the stop). Nera's default now does
the same when the receive sees the client's end. With the option off, both engines drop the socket
only when the service does, so the step after a reset or half-close starts once the server has
handled it on both engines. The restart lane has no client reset or half-close, so the option
changes nothing there.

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
when the peer closes or resets it, and Nera when the peer closes it, so the two no-close copies
also set `{exit_on_close, false}`; without that the engines could not leak, and the byte-drop
counts stream bytes because the size of one read differs by engine and timing.

The run prints one `PASS` or `FAIL` line per rule and engine, then `fuzz_complete`.
`fuzz-summary.json` holds the totals the soak checker reads. `results.jsonl` holds one row per
seed. When an engine breaks a rule, its row also holds the rule's text and what the harness saw at
the miss: the op or check that missed, and the service port's connections with each service end
beside its client's end (TCP state, unacknowledged bytes, retransmit timer and count). It also
records whether the socket count or the awaited marker arrived within 10 s afterwards.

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

## Performance: the Gate 3 harness

Gate 3 measures what the same pinned service costs on Nera and on BEAM.
[`check_echo_perf.py`](check_echo_perf.py) records throughput, p50 and p99 latency, peak and
steady resident memory (RSS) and CPU under ordinary load and bursts. Its `check` command judges
the service-fit budgets below. A run needs Linux x86-64, Python 3.11 or later, `unshare`, `ip`
and Erlang/OTP **27.3.4.6** with **ERTS 15.2.7.4** on the `inet` backend. It imports helpers from
`check_echo_gate.py`, `check_echo_fuzz.py` and `check_echo_soak.py` and changes none of Gate 1's,
so Gate 1's pinned input hashes stay valid.

A qualifying run measures the exact native `echo_server` that Gate 2 measured, with the
`echo_server.erl` it was built from (Gate 2's scratch copy with the 1,024 backlog):

```sh
python3 examples/check_echo_perf.py run --native gate2/echo_server --source gate2/echo_server.erl \
    --expect-native-sha256 SHA256_OF_THE_GATE_2_ARTIFACT --out perf-out
```

The harness compiles the given source with `erlc` for BEAM and runs the given artifact for Nera.
It refuses to start unless the artifact's sha256 is the one given, the OTP release is the pinned
one and the host is Linux x86-64. Its results then say `"qualifying": true`, which means only that
these checks passed: the run qualifies when the sha256 given is the Gate 2 artifact's. Runs alternate engines, BEAM first in odd runs and Nera first in even
ones, inside one user and network namespace with only loopback. Both engines get `--schedulers`
schedulers (default 4). The default 5 runs of 60 s per engine take about 36 minutes.

Each run starts the engine's service fresh and drives it through these phases:

| Phase | Load |
| --- | --- |
| Warm-up | 64 connections echo 1 KiB in a closed loop for 3 s. Not reported. |
| Idle | 64 connections, each after one echo, held 5 s with no traffic. |
| Ordinary load | 64 persistent connections echo 2,000 payloads per second in all on a fixed schedule, cycling through 64, 512, 1,024 and 4,096 bytes. 100 short-lived connections per second each echo 1 KiB, then half-close. It lasts `2 × --seconds + 50` s. |
| Burst | `--seconds` into ordinary load, the Gate 2 soak's burst: 1,000 connections opened over 10 s, each echoing 64 KiB in 4 KiB writes, held 30 s, then half-closed. |
| Throughput | 64 connections echo 1 KiB in a closed loop for half of `--seconds`, at least 5 s. The first second is ramp-up and is not counted. |
| Bulk | One connection streams 10,000 chunks of 10 KiB, as `benchmarks/bench_tcp_throughput.erl` does, and reads the echo back. |

Four client processes (`--client-workers`) share the connections. An echo's latency runs from its
send to the last byte of its reply, which is checked byte for byte. Ordinary echoes run on a
schedule: an echo held back because the previous one on its connection was late counts from when
it was due, so a stall shows in every echo it delayed, not only the first. A short-lived
connection's latency runs from its connect to the EOF after its half-close.

A sampler reads the service's RSS and CPU every 0.25 s, from `/proc` on Linux and `ps` on macOS.
Each run reports these windows:

| Window | Span | Numbers |
| --- | --- | --- |
| `idle` | The idle hold, after its first 0.5 s | CPU, steady RSS |
| `ordinary` | Ordinary load before the burst | Echoes per second, p50, p99 and maximum latency, the same for short-lived connections (`connection_*`), CPU, steady and peak RSS |
| `burst` | From the burst's start to its last close | Burst echo latency and MiB/s, ordinary latency during the burst (`ordinary_*`), CPU, peak RSS |
| `settle` | `--seconds` from 50 s after the burst started | Ordinary echo latency, CPU, steady RSS |
| `throughput` | The closed loop after ramp-up | Echoes per second, latency, CPU, CPU milliseconds per 1,000 echoes, client CPU |
| `bulk` | The stream | MiB/s |
| `process` | The whole run | The kernel's peak RSS for the service, total CPU seconds |

CPU is in cores: the CPU seconds the service used in a window over the window's length. Steady
RSS is the median sample of the window's second half and peak RSS its largest sample.
Percentiles are nearest-rank, as in `benchmarks/native_latency/run.py`.

A run is void when an echo came back wrong or 10 s late, when a connection failed, when the
service exited on its own, or when fewer than 1,000 burst connections completed. Void runs are
listed and left out of the medians. When a closed-loop client process used 90% of a core or more,
the harness prints a `NOTE`: that run's throughput may be the client's limit, not the service's.

The harness writes to `--out`:

- `meta.json`: platform, kernel, CPU count, Python, OTP and ERTS versions, the `erl` command, the
  sha256 of the artifact, source and BEAM file, the load settings and `qualifying`.
- `results.jsonl`: one record per engine and run, with every window, the client failure
  counters and first errors, `phase_starts` in seconds from the service's start, and the count and
  unusual lines of the service's output.
- `samples.jsonl`: every service sample of each run, in seconds from the service's start.
- `latencies/ENGINE-RUN.json.gz`: every echo of each phase as `[start, latency, bytes]`, the start
  in seconds from the phase's start and the latency in microseconds.
- `summary.json`: for each engine the median of each headline number over its valid runs, and
  Nera's median over BEAM's.

It prints one `METRIC` line per headline number, with both medians and their ratio, then
`perf_complete`. The exit status is 1 when any run was void.

`--rehearsal` allows another platform, another OTP release and a fresh build with
`--nera COMPILER`; the results then say `"qualifying": false`. On Linux a rehearsal still runs
in a namespace on port 4000. macOS has no network namespaces, so there the harness builds a copy
of the service that listens on 127.0.0.1 only, on the first free port from 4001. Other programs
on the host then share its CPUs and its ephemeral ports.

```sh
python3 examples/check_echo_perf.py run --nera target/release/nera --out perf-rehearsal \
    --runs 2 --seconds 20 --rehearsal
```

The service writes a line per connection, and the harness drains it from a pipe. On a macOS host,
writing those lines to a regular file cost about 14 ms each, which held both engines near 100 new
connections per second.

### Gate 3 service-fit budgets

Judge the `summary.json` medians over five valid runs per engine, with no void runs, on a quiet
Linux x86-64 host using the exact Gate 2 artifact. These are service-fit limits for this workload,
not general performance guarantees. The checker reads `summary.json` and the offered rate in
`meta.json`, including its `qualifying` flag; it reports each check as PASS or FAIL and exits 1
if any fails or evidence is missing:

```sh
python3 examples/check_echo_perf.py check --out perf-out
```

| Budget | Service-fit limit | Nera median on the qualifying run | BEAM median |
| --- | --- | --- | --- |
| Ordinary and throughput | `ordinary.echoes_per_s` equals the offered 2,000/s; `throughput.echoes_per_s` ≥ 50,000/s | 2,000/s; 121,022/s | 2,000/s; 131,655/s |
| Ordinary latency | `ordinary.p99_ms`, `burst.ordinary_p99_ms`, `settle.p99_ms` each ≤ 1 ms | 0.326 / 0.445 / 0.328 ms | 47.943 / 47.961 / 47.950 ms |
| Throughput latency | `throughput.p99_ms` ≤ 5 ms | 2.307 ms | 0.732 ms |
| Connection and burst latency | `ordinary.connection_p99_ms` and `burst.p99_ms` each ≤ 1.25× BEAM | 0.939 / 48.646 ms | 1.083 / 49.562 ms |
| Steady memory | `idle`, `ordinary`, `settle` `rss_steady_mib` each ≤ 1.0× BEAM | 36.9 / 21.2 / 31.9 MiB | 69.6 / 70.6 / 74.8 MiB |
| Peak memory | `burst.rss_peak_mib` and `process.peak_rss_mib` each ≤ 256 MiB | 181.1 / 180.4 MiB | 83.5 / 82.3 MiB |
| CPU | `ordinary`, `burst`, `settle` `cpu_cores` and `throughput.cpu_ms_per_1k` each ≤ 1.0× BEAM | 0.351 / 0.425 / 0.358 cores; 16.978 ms | 0.830 / 0.871 / 0.831 cores; 29.190 ms |
| Idle CPU | `idle.cpu_cores` ≤ 0.05 core | 0.033 core | 0.000 core |

The qualifying Gate 3 run (NERA-786) passes all these limits, with five valid runs per engine
and no voids. BEAM's closed-loop client reached nearly a full core, so its closed-loop numbers
are a floor rather than its service ceiling. Nera used about 164 KiB per open connection after a
64 KiB echo, against about 7.5 KiB on BEAM; the peak limit is specific to this burst workload.
The checker judges the recorded budgets, not artifact provenance or host quietness; those still
need separate verification as described above.

### What the Gate 3 rehearsals showed

The harness was rehearsed with fresh builds of the service, not the Gate 2 artifact, before any gate
run. These are observations to expect, not results of the gate:

- On a macOS arm64 host with 36 CPUs and OTP 29.1.3, all 10 runs of the default settings were
  valid, and each engine's run took about 216 s. Other work on the host put its load average
  between 17 and 98, and the ordinary p99 ranged from 0.3 ms to 122 ms between runs. Latencies
  from a shared host do not compare; a qualifying run needs a quiet one.
- On a GitHub-hosted Linux x86-64 runner with 4 vCPUs, inside the namespace, every run was valid
  and each engine's run took about 116 s at `--seconds 20`. Every BEAM echo of 4,096 bytes took
  about 41 ms, while echoes of 512 and 1,024 bytes took about 0.08 ms on both engines. BEAM's
  ordinary p99 was therefore about 41.8 ms and Nera's about 0.22 ms. The 64-byte echo that comes
  next on each connection waited for it and counted about 9 ms from when it was due. The delay
  matches the 40 ms that Linux can hold back an acknowledgement; its cause is not diagnosed. BEAM
  showed no such delay on the macOS host.
- The burst set the service's peak memory on both hosts: about 194 MiB on Nera and 95 MiB on BEAM
  on macOS, and about 177 MiB and 66 MiB on Linux. After the burst, Nera's steady memory fell to
  about 33 MiB on macOS while BEAM's stayed near 82 MiB.
- On Linux the peak that `os.wait4` reports for a child also counts the harness's own memory at the
  fork, which grows with each run's echoes: it showed up to 701 MiB for a Nera service whose
  samples peaked at 180 MiB. The harness therefore reads the service's peak from `/proc` before it
  stops the service.
- Ubuntu 26.04's `erlang-nox` package is OTP 27.3.4.6 with ERTS 15.2.7.4, the pinned release.

## Deploy and roll back: the Gate 4 kit

Gate 4 installs the exact artifact on a clean target with its checksums and runtime
dependencies on record. It verifies startup, health and crash reporting, exercises a
graceful restart, and rolls back to a working BEAM deployment.
[`echo_deploy.py`](echo_deploy.py) is that kit for the echo service, and
[`check_echo_deploy.py`](check_echo_deploy.py) runs the whole sequence on one target. Both use
only Python's standard library. The kit prepares the gate; a rehearsal does not qualify Nera.

### Package on the build host

The build host needs Linux x86-64, `readelf` and Erlang/OTP **27.3.4.6** with **ERTS
15.2.7.4**. Give it the exact native executable, never a rebuild: fresh builds of identical
sources can give different binaries. For the qualifying run that is the Gate 2 soak's
`echo_server`, built from the scratch copy with the 1,024 backlog, with the compiler and runtime
archive that built it:

```sh
python3 examples/echo_deploy.py package --native gate2/echo_server --source gate2/echo_server.erl \
    --compiler gate2/nera --runtime gate2/libnera_runtime.a --out echo-kit
```

`--erl` selects another `erl` than the one on `PATH`. The bundle holds:

- `native/echo_server`: the artifact, byte for byte.
- `beam/`: an OTP 27.3.4.6 release of the same source, made with `systools`. It includes ERTS,
  `kernel` and `stdlib`, so the rollback needs no Erlang installation on the target either. It
  starts the service with `-eval 'echo_server:start().'`, as the Gate 1 and Gate 2 checks do.
- `source/echo_server.erl` and `kit/` with both scripts.
- `manifest.json`: the sha256, size and executable bit of every file; the sha256 of the source,
  compiler and runtime archive; the OTP and ERTS versions; and both engines' commands. For every
  ELF file it records, from `readelf`, the program interpreter, needed libraries, run paths and
  required symbol versions. `glibc_required` is the newest `GLIBC_` version any of them needs.

### Install on a clean target

The target needs Linux x86-64, glibc at least `glibc_required`, and Python 3.9 or later. Copy
the bundle there and run:

```sh
python3 echo-kit/kit/echo_deploy.py install echo-kit --prefix /opt/echo
```

Install refuses when a file differs from the manifest, when Erlang/OTP is on `PATH` or in its
usual places, when glibc is too old, or when the dynamic loader cannot resolve a needed library.
It asks the loader with `ld.so --list`, which is what `ldd` runs. It copies the bundle to
`/opt/echo/releases/<id>/`, where `<id>` starts the artifact's sha256, and checks the copy again.
Then it points `/opt/echo/current` at the native engine. The bundle can be deleted afterwards.

The service binds port 4000 on every interface. Run it only on an isolated network, such as a
container started with `--network none`.

### Run, restart, crash and roll back

```sh
kit="python3 /opt/echo/releases/<id>/kit/echo_deploy.py"
$kit start --prefix /opt/echo        # supervisor and service; waits for the ready line, then probes
$kit health                          # probe 127.0.0.1:4000
$kit status --prefix /opt/echo
$kit restart --prefix /opt/echo      # graceful restart, then probe
$kit crash-check --prefix /opt/echo --mode emfile    # or --mode kill
$kit rollback --prefix /opt/echo     # switch to the BEAM release, restart, probe
$kit forward --prefix /opt/echo      # back to the native artifact
$kit verify /opt/echo                # the installed release against its manifest
$kit stop --prefix /opt/echo
```

`start` runs the kit's supervisor in the background. It starts the current engine with a clean
environment and writes the service's output to `var/log/service.log`. It records every start,
ready line and exit in `var/log/events.jsonl`. When the service exits without being asked, the
supervisor writes `var/log/crash-<run>.txt` with the exit status or signal and that run's output.
A BEAM crash dump is kept as `erl_crash-<run>.dump`. The supervisor starts the service again after
1 s and, like systemd's default limit, gives up after five failures within 10 s. Logs are not
rotated.

The health probe first sends 14 bytes with NUL, 0xff and CRLF and checks their exact echo on the
open connection. It then sends 8,448 position-indexed bytes and half-closes, and requires the
exact echo followed by EOF, all within 5 s. It fails on Gate 2's planted builds that drop the
4,096th byte or never close after a half-close.

A graceful restart sends SIGTERM and waits up to 5 s for the process to exit; a SIGKILL after that
is recorded. It then starts the current engine and waits for `Listening on port 4000`. Neither
engine runs the service's own 200 ms drain on SIGTERM: `echo_server:stop/1` needs a caller inside
the VM, and the service has no control protocol. Nera's runtime installs no SIGTERM handler, so the
native process ends at once and the kernel closes its connections. BEAM logs `SIGTERM received -
shutting down` and runs `init:stop()`, which kills the service's processes. It exits with status 0
after about one second. Either way, an open connection ends with EOF or a reset.

`crash-check --mode emfile` crashes the running service for real. It lowers the process's
descriptor limit with `prlimit` and connects until accept fails with `emfile`. The acceptor exits
with `{accept_failed, emfile}` and the server with `{acceptor_stopped, ...}`. The check requires
the runtime's own report in the crash file: `Error in process <0.N.0>: exit:...` from Nera, or
`Runtime terminating during boot (...)` and a crash dump from BEAM. It also requires the restart
and a passing probe. `--mode kill` sends SIGKILL, as the kernel's out-of-memory killer would. It
requires the supervisor's record of the signal, the restart and a passing probe.

`rollback` points `current` at the BEAM release and restarts the service; `forward` points it back
at the native artifact. Installing a new release points `current` at its native engine for the
next start or restart; reinstalling the current release keeps the engine it runs.

### The Gate 4 sequence (`check_echo_deploy.py`)

On the target, with an empty prefix:

```sh
python3 echo-kit/kit/check_echo_deploy.py --bundle echo-kit --prefix /opt/echo --out deploy-out \
    --expect-native-sha256 <sha256 of the Gate 2 artifact>
```

It prints one `PASS` or `FAIL` line per step, then `deploy_complete`.
`deploy-out/deploy-results.json` holds each step's readings, and `deploy-out/logs/` the service
log, events and crash files.

| Step | Passes when |
| --- | --- |
| `clean_target` | Linux x86-64, no Erlang/OTP, no `nera` compiler and nothing installed at the prefix. |
| `bundle_matches_manifest` | Every file matches, dependencies were recorded, and the artifact has the expected sha256. |
| `tampered_bundle_refused` | Install refuses a copy whose artifact has one changed byte, and installs nothing. |
| `install` | Install succeeds and points at the native engine. |
| `start_native` | Ready line and passing probe. `/proc/<pid>/exe` is the installed artifact with the manifest's sha256, and the process maps no file of the BEAM release. |
| `graceful_restart_native`, `graceful_restart_beam` | The old process ends on SIGTERM, or exits 0, without SIGKILL or leftover processes. An idle client gets EOF or a reset within 2 s. The new process is ready within 5 s of the SIGTERM and passes the probe. |
| `crash_report_native_emfile`, `crash_report_beam_emfile` | Non-zero exit and a runtime report of `{acceptor_stopped,{accept_failed,emfile}}`; BEAM also wrote a crash dump. A new process passes the probe. |
| `crash_report_native_kill`, `crash_report_beam_kill` | The exit is recorded as SIGKILL with a crash file, and a new process passes the probe. |
| `rollback_to_beam` | The running executable is the release's `beam.smp` with the manifest's sha256, and the probe passes. |
| `forward_to_native` | The native artifact runs again and passes the probe. |
| `stop` | The supervisor and service exit without SIGKILL, and port 4000 is free. |

### What the GitHub-hosted rehearsal showed

The kit was rehearsed on a GitHub-hosted Ubuntu 24.04 x86-64 runner. It used a fresh build of the
service, not the Gate 2 artifact, and OTP 27.3.4.6 from `erlef/setup-beam`. The target was an
`ubuntu:24.04` container with only `python3` added, started with `--init --network none`. It had
glibc 2.39 and Python 3.12.3. All 14 steps passed. These are observations to expect, not results
of the gate:

- The native executable needs `libm.so.6`, `libgcc_s.so.1`, `libc.so.6` and the loader, and glibc
  2.34. The BEAM release built there needs glibc 2.38, so `glibc_required` was 2.38. Its
  `beam.smp` also needs `libtinfo.so.6`, `libz.so.1` and `libstdc++.so.6`; the target had them.
- The native service was ready about 10 ms after start. It ended about 1 ms after SIGTERM, and the
  restarted one was ready about 12 ms after the signal.
- BEAM exited with status 0 about 1.07 s after SIGTERM, and its replacement was ready about 1.2 s
  after the signal.
- The probe took about 1 ms. Each emfile crash ended with exit status 1 and the runtime report
  `{acceptor_stopped,{accept_failed,emfile}}`; BEAM also wrote its crash dump.
- Install refused an Ubuntu 24.04 target with the `erlang-base` package, naming `/usr/bin/erl`. It
  refused an Alpine 3.21 target because it has no glibc.
- In a `busybox:glibc` container, which has no `libgcc_s.so.1`, `ld.so --list` printed no listing.
  It exited with status 127 and the error `cannot open shared object file`. Install treats any
  failed listing as a refusal and shows the loader's error.

Run the kit's tests with
`NERA_COMPILER=target/release/nera python3 -m unittest discover -s examples -p 'test_echo_*.py'`.
Without `NERA_COMPILER`, the health probe cases skip.

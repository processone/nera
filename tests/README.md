# End-to-End Test Suite for nera

Erlang end-to-end tests for the nera compiler. Some tests are adapted from the
[Erlang/OTP](https://github.com/erlang/otp) compiler and emulator test suites
(Apache 2.0 license); others are written specifically for nera.

For current results and known failures, see
[project status](../docs/PROJECT_STATUS.md). A successful process exit alone is
not proof that every assertion ran: the October baseline reproduces an early,
successful exit after a suspended exception. Use an explicit `%% EXPECT:`
completion marker for regressions where reaching the end is essential.

## Running

```bash
# Run all tests (parallel by default)
nera test

# Run specific tests (glob pattern)
nera test guard_*
nera test match_*

# List available tests
nera test --list

# Control parallelism and timeout
nera test -j 4 --timeout 30

# Check native crash reports, entry exit status and closed-pipe behavior
python3 scripts/test-stacktrace-order.py
```

The legacy shell script `./tests/run_tests.sh` is still available but `nera test`
is the recommended runner — it runs tests in parallel, has colored output, and
produces a failure summary. `nera test` checks that each `%% EXPECT_STDERR:`
substring appears in the program's stderr after a successful exit.
`%% EXPECT_STDERR_COUNT: N text` checks for exactly `N` non-overlapping
occurrences, including zero. Use `%% EXPECT:` when a test also needs a stdout
completion marker.

The crash-report script builds the entry points in `entry_process_exit.erl` as
separate native executables to check stderr and exit status, since `nera test`
expects programs to succeed.

Each native test executable and its object files live in a fresh temporary
directory retained until execution finishes, then removed on success, failure or
timeout. On Unix, Nera creates it with mode 0700, regardless of the umask, under
a temporary root whose ownership and ancestry prevent replacement by other
users. A sticky shared `/tmp` is supported. If a custom temporary root is unsafe,
Nera instead creates the disposable directory directly under a protected `HOME`.
If neither location is protected, the test fails before compilation. Existing
PID-based paths are never reused, changed or removed. Tests normally execute
with the caller's working directory so relative inputs continue to work. A
fixture that writes files can add a `%% SCRATCH_CWD` line and use relative paths
instead: the runner starts it in per-test scratch and removes the outputs on
exit. The legacy shell runner also honors this marker. When running a marked
executable directly, give it an empty, disposable working directory.

Run `python3 scripts/test-test-storage.py` after rebuilding. On Unix it checks
private linker storage, cleanup, and that a scratch fixture cannot write into
the caller's working directory.

## TCP receive timeout regression

Keep TCP fixtures that use only local clients on `127.0.0.1` by passing
`{ip, {127,0,0,1}}` to `gen_tcp:listen/2`. A loopback client alone does not
restrict the listener. This keeps local tests off external interfaces, even
when their compiled executables are run outside the test runner.

`nera test tcp_recv_timeout` exercises the `gen_tcp:recv/3` deadline contract
on real loopback sockets: idle reads with zero and positive lengths, zero
polling, retained partial exact reads, data arriving before the deadline, and
socket reuse with `infinity` and `recv/2`. It checks elapsed monotonic time and
requires the `recv_timeout_ok` completion marker. The delayed sends deliberately
cross a completed receive's deadline to detect a stale timeout waking a later
receive. The same fixture runs on BEAM with `erlc` and `tcp_recv_timeout:test/0`.

`tcp_recv_timeout_active` checks recovery through raw `{active, true}` and
`{active, once}`, retained lines longer than a read chunk, and byte order when a
retained line prefix is followed by new socket data. It requires
`recv_timeout_active_ok` and also runs unchanged on BEAM. These assertions prevent kernel-only readiness or
line scanning from stranding retained bytes or delivering later bytes first.

`tcp_recv_fin` exercises the Unix socket reactor. On Windows, passive receives
that wait are finished by the readiness thread instead, and this fixture does
not run there. The generic native runner skips it; the Linux and macOS end-to-end jobs build
and run it separately and require `tcp_recv_fin_ok`. The same fixture runs on
BEAM with `erlc` and `tcp_recv_fin:test/0`. See the
[raw passive TCP FIN reproduction](../COMPATIBILITY.md#raw-passive-tcp-peer-fin-regression).

`tcp_local_close` keeps the loopback peer open and closes the local socket
while another process waits in an exact receive or a backpressured send.
Each waiter must return `{error, closed}` within two seconds of the close.
The generic runner skips this Mio-only fixture; Linux and macOS end-to-end jobs
build it with `-e tcp_local_close:test` and require `tcp_local_close_ok`.

`tcp_overlapping_receive` parks an exact receive holding a two-byte prefix,
then lets a second receive on the same socket take its wait. The first
receive must return `{error, eintr}` within two seconds, and the prefix must
stay on the socket for the next read. An interrupted caller that retries
takes the wait back and reads the second receive's prefix at once. A
backpressured send that parks instead leaves the receive waiting: it must
have no answer 200 ms later, and the peer's next two bytes must complete it
with its prefix before the send returns `ok` once the peer reads.
After each case, with every caller still alive, the fixture checks two
things apart. A local close must reach the peer as `closed`, which a close
sends even while a caller still holds the descriptor. Then the process's
open descriptors must fall by the case's two sockets within two seconds,
which shows that no answered caller still holds the socket. OTP instead
refuses a second receive with `{error, ealready}`, so this fixture runs on
Nera only. Like `tcp_local_close`, it is skipped by the generic
runner; the Linux and macOS end-to-end jobs build it with
`-e tcp_overlapping_receive:test` and require `tcp_overlapping_receive_ok`.

`tcp_parked_send` parks a backpressured send, confirmed by the peer reading
its first record, then starts a receive or a second send on the same socket.
The receive must get the peer's `ping` within two seconds while the send still
waits, and once the peer reads, the first send must return `ok`. A second send
must still be waiting 200 ms after it parks, and the peer must then read the
first send's bytes and the second's, whole and in that order, before both
return `ok`. With `{send_timeout, 1500}` the send must return
`{error, timeout}` while a receive beside it keeps waiting and then gets the
peer's next bytes. The fixture runs unchanged on BEAM, where the writer sends
twice in the first case because OTP queues a first large send. Like
`tcp_local_close`, it is skipped by the generic runner; the Linux and macOS
end-to-end jobs build it with `-e tcp_parked_send:test` and require
`tcp_parked_send_ok`.

`tcp_send_timeout` checks the `send_timeout` option. Its default is
`infinity`, accepted sockets inherit it from their listener, `inet:setopts/2`
refuses a bad value with `{error, einval}`, and `connect` and `listen` refuse
one with `badarg`. It then fills a socket whose peer never reads. The send that
no longer fits must return `{error, timeout}` after the 200 ms timeout. A send
after `send_timeout` changes to 600 ms must wait that long. It requires
`tcp_send_timeout_ok`, runs on the Unix reactor and in the Windows smoke,
and also runs unchanged on BEAM.

`tcp_socket_options` checks option validation, first-wins `setopts/2` lists,
option readback and calls after local close. It checks IPv4 TOS at
`setopts/2`, listen, connect and accept, with the same assertions in Windows
smoke: native OTP 29.1.3 on Windows 11 returned the same TOS values as on
macOS. These are socket readbacks, not a check of packets on the wire. To
report the TOS results on an OTP installation, compile the fixture with
`erlc` and run `tcp_socket_options:tos_probe/0`.

The [Windows smoke script](../scripts/test-windows-smoke.py) runs the
[listed fixtures](../scripts/windows-tcp-fixtures.txt) with a native
MSVC compiler: the TCP fixtures below and `platform_contracts`, which asserts
append-mode positional writes and named-service lookup per platform. `tcp_accept_kill` waits until eight acceptors are blocked,
kills them, then exchanges data over a new connection without reopening the
listener. `tcp_reactor` and `tcp_reactor_stress` assert public socket behavior
on Windows; the Unix reactor's internal paths are not exercised there.
`inet_accept_native` checks that a zero-timeout accept returns `{error, timeout}`
on an empty listener before and after a loopback connection is accepted, and
`{error, closed}` after the listener closes. The latter distinguishes a poll
from returning a timeout without trying to accept.
`tcp_idle_passive` runs a passive echo server with one waiting acceptor and a
waiting receiver for each of 1,000 idle loopback connections. A new client and
then every idle one must still be echoed. Hosts other than Windows run it with
100 connections.
`tcp_parked_send_connect` stalls sixteen senders on sockets whose peers do not
read, each sending far more than its socket's buffers hold, and an echo server
must still accept and echo a new client. Once eight connects that wait for
an answer have all started, another client must be echoed while they wait: on
Windows they go to a closed port, which it refuses after about two seconds, on
macOS to `127.0.0.2`, which it does not answer, and on Linux to a listener
whose queue is full. Each then answers as it would alone, the refusal on
Windows and `{error, timeout}` at its 3 s deadline elsewhere; where a name
reaches the port, as on Windows and Linux, half of them connect by name. Each
stalled peer then reads every send whole.
`gen_udp_passive`, `udp_wait_native`, `tcp_connect_late_native` and `timed_wait_native`
cover the nonblocking UDP wait with its cancellation, late connect completions,
and the timed helpers' deadline and caller-exit rules on Nera only.
`timed_wait_native` checks that neither a value nor an exception can escape
at the deadline. It also checks that cleanup discards both admitted alias
replies while preserving unrelated mail with the same tuple shape.

The end-to-end `inet_sockets` fixture checks accept order with two loopback
connections and bounded timeouts. It also runs in the Windows smoke, where
`inet:getifaddrs/0` reads the interfaces from `GetAdaptersAddresses`.

`tcp_bif_dispatch` runs direct and dynamic TCP calls on real loopback sockets.
It checks accepted line framing, timeout, active delivery, and cleanup when
an owner exits. `tcp_dynamic_exports` checks `erlang:function_exported/3`
for every native `gen_tcp` and `inet` function. It uses `erlang:apply/3` and
external funs to call the ones that used to raise `undef`, through both a
tail and a non-tail `apply/3` call. Its loopback peers
verify that `lists:foreach(fun gen_tcp:close/1, Sockets)` closes both connections.
It also starts `gen_tcp:accept/1` and `gen_tcp:send/2` with `spawn_monitor/3`:
the acceptor exits normally once a client connects. Run
`nera test tcp_dynamic_exports` natively or
`scripts/compare-beam-trace.sh tcp_dynamic_exports` to check the same fixture
on BEAM as well.

`tcp_send_backpressure` streams an export in 1 MB sends, holds the peer until
the writer parks, then reads the entire export in order and checks that the
socket remains usable. Windows takes a single send whole however large, so
only a stream of sends parks there. It also runs in the Windows smoke.

Build `tcp_active_backend_policy.erl` separately with the entry point
`-e tcp_active_backend_policy:ENTRY`. Use `mio` or `winsock` for
`ENTRY` to match the runtime under test. Require `tcp_active_backend_policy_ok`
and the selected backend name. It checks who receives active data on ready and
waiting paths and what happens to an oversized active line.

Run `python3 scripts/test-tcp-peer-reset.py path/to/nera` to build and run the
standalone reset fixture. A loopback peer waits for each ready byte before
sending a TCP reset. The fixture checks the Erlang result of a pending passive
receive and the active mailbox notification. Require `tcp_peer_reset_ok`.

## Negative integers in messages

`nera test send_negative_small_int` checks the exact mailbox values for
inline tuples and messages sent by a spawned process, including the native
small-integer boundary. The same fixture runs on BEAM with `erlc` and
`send_negative_small_int:test/0`; it must print `send_negative_small_int_ok`.

## Native send built-ins

`nera test bif_send` checks ordered delivery to a pid, a bare registered name,
and a local `{Name, Node}` through direct calls and dynamic `apply/3`. It
also checks that `priority` does not change delivery order, both return
conventions, dropped messages, invalid destinations, and that invalid options
raise `badarg` without sending. Run the same fixture on non-distributed BEAM
(OTP 28 or later) with `erlc` and `bif_send:test/0`; both engines must print
`bif_send_ok`.

## Binary float text regression

`nera test binary_to_float_text` checks OTP 29's `binary_to_float/1` rules
for radix digits, comma radix, text ending at a NUL and non-binary inputs.
On BEAM OTP 29, run the same fixture:

```sh
(
  set -e
  beam_dir=$(mktemp -d)
  trap 'rm -r "$beam_dir"' EXIT
  erlc -o "$beam_dir" tests/binary_to_float_text.erl
  erl -noshell -pa "$beam_dir" -eval 'ok = binary_to_float_text:test(), halt().'
)
```

Both engines must print `binary_to_float_text_ok`.

## External fun formatting

`nera test external_fun_format` checks that `io:format` with `~p` prints the
module, function name and arity, quoting operator names. Check the same
fixture's exact output on BEAM OTP 29:

```sh
(
  set -e
  beam_dir=$(mktemp -d)
  trap 'rm -r "$beam_dir"' EXIT
  fixture=tests/external_fun_format.erl
  erlc -Wall -o "$beam_dir" "$fixture"
  actual=$(erl -noshell -pa "$beam_dir" -eval 'ok = external_fun_format:test(), halt().')
  expected=$(sed -n 's/^%% EXPECT: //p' "$fixture")
  printf '%s\n' "$actual"
  test "$actual" = "$expected"
)
```

## `gen_server` callback actions

`nera test gen_server_callback_actions` checks continuation ordering, idle and
custom-message timeouts, hibernation and wakeup, and invalid actions. Both
engines must print `gen_server_callback_actions_ok`. Run the same fixture on
BEAM OTP 29 with nanosecond native monotonic time units, as in Linux x86-64 CI.
The deadline-limit assertions do not apply to BEAM builds with coarser native
units.

```sh
(
  set -e
  beam_dir=$(mktemp -d)
  trap 'rm -rf "$beam_dir"' EXIT
  erlc -Wall -o "$beam_dir" tests/gen_server_callback_actions.erl
  erl -noshell -pa "$beam_dir" \
    -eval '1000000000 = erlang:convert_time_unit(1, second, native),
           logger:set_primary_config(level, emergency),
           ok = gen_server_callback_actions:test(), halt().'
)
```

## Focused runtime contracts

The [runtime contract index](../docs/RUNTIME_CONTRACTS.md) names the semantic
responsibility and limits of six existing fixtures. Run their assertions
unchanged on native default/single schedulers and a recorded OTP 29 patch:

```sh
python3 scripts/test-runtime-contracts.py \
  --compiler-source "$(git rev-parse HEAD)" --out /external/results/contracts.json
python3 scripts/test-runtime-contracts-runner.py \
  --out /external/results/contract-rejections.json
```

Build the matching runtime before the compiler. These focused journeys retain
exit, assertion and completion evidence in JSON; they do not replace the full
project gate or establish compatibility beyond their owning assertions.

## User atom keys in small maps

Run `nera test map_user_atom_order` for the native fixture. CI also runs the
same assertions on BEAM. To run them locally with OTP 29:

```sh
(
  set -e
  beam_dir=$(mktemp -d)
  trap 'rm -rf "$beam_dir"' EXIT
  erlc -o "$beam_dir" tests/map_user_atom_order.erl
  erl -noshell -pa "$beam_dir" -eval 'ok = map_user_atom_order:test(), halt().'
)
```

Both engines must print `map_user_atom_order_ok #{alpha => 2,mid => 3,zeta => 1}`.

## Project EUnit configuration

A project can select EUnit in `nera.toml`:

```toml
[project]
name = "my_app"
# Explicit compatibility mode for unavailable remote APIs in OTP dependencies.
defer_undefined = true

[deps]
eunit = { path = "/path/to/otp/lib/eunit-2.11" }

[test]
framework = "eunit"
modules = ["my_app_tests", "other_tests"]
src = ["test"]
```

Run `nera deps get` first, then `nera test --timeout 60`. EUnit source and its
required support modules must be available as external dependencies; for the
validated OTP version, this includes `gb_trees`. The Cowlib runner documents
that setup. Dependencies are not downloaded implicitly by `nera test`.

`modules` is a required, nonempty list of unquoted module identifiers. `src`
adds test source directories relative to the project root; when omitted, an
existing `tests/` directory is used. Production sources, include paths, OTP
root and resolved `.nera/deps` dependencies are inherited from the project.
Test modules should use `-include_lib("eunit/include/eunit.hrl")` or explicitly
request `eunit_autoexport`; the runner does not add a global `TEST` define.

`nera test --list` lists configured modules without compiling. Patterns select
modules to execute (`nera test 'my_app*'`); a pattern matching none is an error.
All selected modules execute cumulatively in one native EUnit program, using
EUnit's scheduling (`-j` applies to the legacy runner only). `--verbose` requests
EUnit's detailed output. `--timeout` bounds the whole suite's execution, not
compilation. The compilation directory is temporary and cleaned on completion;
tests execute from the project root so relative fixture paths still work.
Assertion failures, exceptions, timeouts and missing completion return a
nonzero status. `--no-warnings` suppresses warnings, while semantic errors
(including undefined local functions) remain compilation failures. Without
`[test]`, the existing `test/0` runner is unchanged.
The validated EUnit scope does not yet include captured test I/O or all OTP
helpers. Some EUnit failure details still render partially (`~P` and stacktrace
formatting); the failure count and command status remain checked. See
[Cowlib validation](integration/cowlib/README.md).

To run the project runner regressions with external OTP sources:

```sh
python3 tests/integration/eunit/project_test.py \
  --nera ./target/release/nera --eunit /path/to/otp/lib/eunit-2.11 \
  --gb-trees /path/to/otp/lib/stdlib-8.0.3/src/gb_trees.erl
```

## Convention

Each `.erl` file defines a module that exports `test/0`:

- `test/0` returns `ok` on success
- Failure is signaled by `badmatch` crash (pattern `Expected = actual()`)
- The `id(I) -> I` function prevents compile-time constant folding
- Tests print `ok` via `io:format("ok~n")` before returning

## Skip Markers

Tests that exercise known-broken features use a first-line comment:
```erlang
%% SKIP: description of the issue
```

These are automatically skipped by the runner and show up as SKIP in output.

## Test Inventory

### Arithmetic & Literals

| Test File              | Feature Category                       | Assertions |
|------------------------|----------------------------------------|------------|
| `arith_basic.erl`      | Integer arithmetic, bitwise ops        | ~20        |
| `arithmetic_tuple_send.erl` | A tuple compared before binary/unary arithmetic and then sent retains its value when arithmetic blocks merge, including folded arithmetic; native and BEAM | 5 paths |
| `arith_float.erl`      | Float arithmetic                       | ~10        |
| `unary_plus.erl` | Unary plus numeric identity (big integers, float bits and signed zero), non-number badarith, ignored results, guards, try short-circuiting, precedence, operand evaluation, first arguments/elements, maybe bodies, bare binary segments, signed literal patterns and conditional compilation; also run on BEAM | Table-driven |
| `float_arith_badarith.erl` | `/` with a zero divisor, signed zeros included, float overflow of `+`, `-`, `*` and `/`, and integers too large for a float raise `badarith`: inside `try` before a later send, in guards and in an uncaught process; literal operands; finite and underflowing results unchanged; a false list or binary comprehension filter stops the later filters; also run on BEAM | Table-driven |
| `float_conversion_badarg.erl` | `float/1` of an integer that rounds beyond the float range and `binary_to_term/1` of an encoded infinite or NaN float raise `badarg`: direct, `apply` and fun reference calls, guards, inside a list and in an uncaught process; conversions at the edge of the float range unchanged; also run on BEAM | Table-driven |
| `float_bigint_rounding.erl` | `float/1`, guards, float arithmetic, `math:pow/2` and `/float` segments round a big integer just above or exactly halfway between two floats to the nearest float, ties to even, including set bits in the third 64-bit word or below and 65-bit integers: direct, `erlang:`, `apply` and fun reference calls; also run on BEAM | Table-driven |
| `list_to_float_text.erl` | `list_to_float/1` reads BEAM's float text: signs, `.` and `,` radixes, exponents, the edges of the float range, underflow to zero, signed zero, long digits against long exponents, text ending at a NUL and `float_to_list/1,2` output; other text, digits beyond the float range before a `,` radix, non-byte elements, improper lists and non-lists raise `badarg`: direct, `apply` and fun reference calls and an uncaught process; also run on BEAM | Table-driven |
| `binary_to_float_text.erl` | `binary_to_float/1` reads BEAM's float text, including comma radix and text ending at a NUL; tests binary slices, partial bytes, bad grammar, overflow and signed underflow on Nera and BEAM | Table-driven |
| `float_literal_out_of_range.erl` | Reject a float literal beyond the float range with OTP's `illegal float` message | (compile error) |
| `base_n_integer.erl`   | Base-N integer literals (16#FF, 2#101) | ~8         |
| `number_separators.erl` | Decimal/base-N/big integer and float separators, macros, patterns and binaries | 11 |
| `char_literal.erl`     | Character literals ($a, $\n, etc.)     | ~6         |
| `escape_sequences.erl` | Hexadecimal (`\x41`, `\x{41}`), control (`\^A`), delete (`\d`) and unknown (`\q`) escapes in strings, quoted atoms, character literals and binaries: expressions, patterns, guards, adjacent strings, binary segments and the names of local, remote, fun reference and `apply/3` calls; also run on BEAM | Table-driven |
| `illegal_escape.erl`   | Reject an escape OTP's scanner rejects (`"\x4g"`) with its illegal-character diagnostic | (compile error) |
| `bigint_arith.erl`     | Arbitrary precision integer arithmetic | ~10        |
| `bigint_bitwise.erl`   | Big integer bitwise operations         | ~8         |
| `bigint_shift_limits.erl` | Large `bsl` and `bsr` counts, sign extension, zero, type errors and the 64-bit bignum shift limit; also run with `erlc` and `bigint_shift_limits:test/0` on BEAM | 11 |
| `bigint_factorial.erl` | Big integer factorial computation      | ~4         |
| `bigint_format.erl`    | Big integer formatting and conversion  | ~6         |

### BIFs

| Test File               | Feature Category                     | Assertions |
|-------------------------|--------------------------------------|------------|
| `bif_conversion.erl`    | atom_to_list, integer_to_list, etc.  | ~20        |
| `bif_list_ops.erl`      | hd, tl, length, element, etc.        | ~20        |
| `bif_type_tests.erl`    | is_integer, is_atom, etc.            | ~30        |
| `bif_binary_conv.erl`   | integer_to_binary, binary_to_integer | ~8         |
| `binary_byte_arguments.erl` | `binary_to_integer/1`, `binary:at/2` and `binary:copy/1` reject partial bytes; integer text rejects underscores; also run on BEAM | 8 |
| `bif_conv_extended.erl` | integer_to_binary/2, integer_to_list/2, binary_to_float/1, binary_to_existing_atom/1, atom_to_binary/2, float_to_binary/1,2 | ~20 |
| `bif_binary_to_atom.erl` | binary_to_atom/1,2: encodings, sub-binaries, badarg, 255-character and large-input `system_limit`, dynamic calls | 50+ |
| `bif_atom_encoding.erl` | binary_to_existing_atom/1,2 and atom_to_binary/1,2: Latin-1 byte range, UTF-8 defaults, encoding validation, sub-binaries, bitstrings, length bounds and dynamic calls; also run on BEAM | Table-driven |
| `calendar_system_time.erl` | calendar:valid_date/1, system_time_to_universal_time/2 (units, flooring, badarg) and universal_time_to_system_time/1, direct, apply and fun reference calls; also run on BEAM | Table-driven |
| `bif_list_to_bitstring.erl` | list_to_bitstring/1: partial bytes, nested lists, bitstring tails, results above the inline size, pieces inside a larger binary; direct, erlang:-qualified, apply and fun reference calls, and badarg inputs through each; also run on BEAM | Table-driven |
| `bif_crypto_hash.erl` | crypto:hash/2 (md5, sha, sha2 family vectors, iodata, RFC 6455 handshake) and crypto:strong_rand_bytes/1: length, variability, apply and fun calls, badarg inputs; also run on BEAM | Table-driven |
| `string_lowercase.erl` | string:lowercase/1: binaries, lists, mixed chardata, full-mapping growth, no final-sigma rule, unchanged input identity, badarg/function_clause inputs, a checksum over every Unicode scalar value; also run on BEAM | Table-driven |
| `string_slice.erl` | string:slice/3: graphemes, binary/list/mixed input, infinity and zero lengths, large counts, lazy invalid UTF-8 in binaries, error inputs; also run on BEAM | Table-driven |
| `file_name_forms.erl` | Filenames as atoms, nested lists, atom tails, binary slices and, on Unix, bytes that are not UTF-8: every `file` call that takes a name reaches the same file; empty names, NULs and terms that are no filename are refused; direct, `apply` and fun reference calls; also run on BEAM | Table-driven |
| `filename_extension.erl` | filename:extension/1: binaries, lists, atoms, nested names, leading dots, trailing slashes, error inputs; also run on BEAM | Table-driven |
| `zlib_streams.erl` | zlib streams as used by cowlib cow_ws and cow_deflate: raw deflate sync-flush with and without context takeover, deflateReset/inflateReset, safeInflate output limit, iodata and flush modes, OTP error reasons, dynamic calls; also run on BEAM | Round trips |
| `bif_process_alive.erl` | is_process_alive/1                   | ~4         |
| `bif_node.erl` | node/0,1: local live/dead PIDs and ordinary/monitor/resource references, badarg, guards, apply and fun calls; Ranch nodedown exit; also run on BEAM | Table-driven |
| `bif_system_time.erl`   | erlang:system_time/1                 | ~4         |

### Binary Operations

| Test File                      | Feature Category                           | Assertions |
|--------------------------------|--------------------------------------------|------------|
| `binary_construct.erl`         | Binary construction, sizes, endian         | ~15        |
| `binary_segment_specifiers.erl` | Signed UTF construction and patterns, ignored flags, repeated identical declarations and binary alias units; same fixture on BEAM | Table-driven |
| `binary_segment_type_conflict.erl` | Reject conflicting binary-utf8 construction types with OTP's conflict message | (compile error) |
| `binary_segment_pattern_conflict.erl` | Reject utf8-signed-binary patterns with OTP's conflict message | (compile error) |
| `bitstring_unit_conflict.erl` | Reject an explicit non-one `/bitstring` unit with OTP's ordered unit-conflict message | (compile error) |
| `bits_unit_zero.erl` | Reject `/bits-unit:0` with OTP's undefined-unit message | (compile error) |
| `bitstring_unit_out_of_range.erl` | Reject an out-of-range unit before `/bitstring` in a pattern with OTP's undefined-unit message | (compile error) |
| `binary_match.erl`             | Binary pattern matching                    | ~12        |
| `binary_pattern_size_failure.erl` | Size-expression exceptions reject patterns: arithmetic and BIF failures, valid sizes, later clauses, heads, funs, try/catch, badmatch, maybe, selective receive and list/binary generators; same fixture on BEAM | Table-driven |
| `binary_pattern_size_overflow.erl` | Debug-safe constant size/unit pre-binding and UTF minimum sums: overflowing and at-limit sizes, case, heads, funs, receive, try/catch, binary/bitstring segments, huge prefixes before UTF-8/16/32 and ordinary extraction controls; also run on BEAM | 23 |
| `binary_string_construction.erl` | Codepoint string segments in construction: UTF-16/32 big, little and native byte order and surrogate pairs, literal and dynamic sizes, units, flags, floats, empty strings, binary-type badarg, arithmetic failures caught in try, guards, try and comprehensions; also run on BEAM | Table-driven |
| `binary_construction_order.erl` | Construction evaluates every segment value and size, value before size and left to right, before any segment check: badarith after earlier bad sizes, binary sources and `/binary` strings, an evaluation trace, comprehensions and same-function try; also run on BEAM | Table-driven |
| `binary_string_patterns.erl`   | Codepoint string segments in case, heads and matches; Latin-1, impossible default values above 255, UTF-8/16/32, following tails and shifted offsets; also run on BEAM | Table-driven |
| `binary_string_pattern_sized.erl` | Reject a sized string in a binary pattern, as OTP's typed_literal_string does | (compile error) |
| `binary_string_pattern_typed.erl` | Reject a non-UTF type on a string in a binary pattern, as OTP's typed_literal_string does | (compile error) |
| `binary_rest_case.erl`         | Deferred binary tails across case arms and joins | 8     |
| `binary_rest_if_try.erl`       | Deferred binary tails read in one `if` or `try ... of` branch: later branches, guards, handlers and `after` bodies, nested and repeated constructs, reads and comparisons after the expression; also run on BEAM | 32 |
| `binary_rest_guard_sequence.erl` | Guard sequences `G1; G2` whose first test raises before it reads a deferred binary tail: `if`, `case`, function head and `receive` guards, three-test sequences, the clause body and a read after the expression; also run on BEAM | 15 |
| `bitstring_size_badarg.erl` | byte_size/1, bit_size/1 and their erlang:-qualified forms: sizes of binaries, sub-binaries, bitstrings and a 100-byte binary, `badarg` for 20 terms that are not bitstrings, guards in heads, `case` and `if`, negated, `orelse` and comma guards, guard alternatives, an iolist walk shaped like Cowlib's `cow_iolists:split/2`; also run on BEAM | Table-driven |
| `bif_byte_size_dynamic.erl` | byte_size/1 through apply/2,3, variable module and function names and fun references (auto-imported, qualified, variable), compared with direct calls: binaries, sub-binaries, match tails, partial-byte bitstrings, 1000-byte binaries; `badarg` for 20 terms that are not bitstrings through each form; also run on BEAM | Table-driven |
| `bif_bitstring_dynamic.erl` | bit_size/1 and is_bitstring/1 through apply/2,3, variable module/function names and local/remote/dynamic fun references: parity with direct size calls for binaries, extracted tails, partial-byte and large bitstrings; badarg or false for 20 non-bitstrings; higher-order consumers and caught-error recovery; also run on BEAM | Table-driven |
| `binary_tail_byte_size.erl`    | Rounded-up deferred /bits, /bitstring and /binary-unit:N byte sizes in expressions/guards, shifted/recursive contexts and materialized controls; also run on BEAM | Table-driven |
| `binary_rest_unit.erl`         | Unsized /binary remainder units in case, heads, matches, shifted/recursive contexts, bound/wildcard tails, receive, maybe and list generators; also run on BEAM | Table-driven |
| `binary_generator.erl`         | Pattern-sized <= generators: widths, units, scaled float widths, bitstrings, UTF, nonfinite floats, mismatches, nesting, shadowing and cursor lifetime; same fixture on BEAM | 90+ |
| `bin_comp_bits.erl`            | Binary comprehensions whose bodies are not whole bytes: 1-, 3-, 4-, 7- and 12-bit pieces, filters, several generators, bitstring and nested-comprehension bodies, results above the inline size, bodies starting inside a byte and bodies sharing a larger binary; also run on BEAM | 22 |
| `bin_comp_badarg.erl`          | Binary comprehensions whose bodies are not bitstrings: integers, byte and binary lists, atoms, floats, tuples, generator values, a late bad value, filters and inner generators raise badarg at that iteration; side-effect traces, exceptions from the body, uncaught exits and valid bodies; also run on BEAM | 24 |
| `binary_generator_unsized.erl` | Reject unsized <= fields instead of looping | (compile error) |
| `binary_generator_unsized_default.erl` | Reject an unsized <= field in the default of a record no code creates | (compile error) |
| `binary_bound_segment.erl`     | Bound segment values (cow_multipart shape), repeated names; case, match, head, receive, maybe, list/binary generators, outer tails in try/catch; fun/generator shadowing | 88 |
| `map_builtin_atom_order.erl` | Built-in atom keys of maps of up to 32 keys iterate in BEAM's order: false before true in keys, values, to_list, fold, iterators, the visits of map, filter and foreach, `~w`/`~p` through io_lib:format and io:format, and term_to_binary; either insertion order, apply and fun calls; error before ok; the 32 built-in atoms BEAM has before it loads a program; other key types first and later atoms last; also run on BEAM | 27 |
| `maps_iterator.erl` | maps:iterator/1 and next/1: every entry once, none at the end, reuse, apply and fun calls, badmap and badarg; also run on BEAM | Table-driven |
| `binary_match_scope.erl` | binary:match/3 scope option: windows, negative lengths, pattern lists, sub-binaries, dynamic calls and badarg inputs; also run on BEAM | Table-driven |
| `bif_list_to_integer_base.erl` | list_to_integer/2: bases 2 to 36, signs, bignums, round trips and badarg inputs through each call form; also run on BEAM | Table-driven |
| `bif_list_to_integer_text.erl` | list_to_integer/1 rejects underscored decimal text and accepts the matching plain decimals; also run on BEAM OTP 29 | Table-driven |
| `rand_uniform.erl` | rand:uniform/1: range and coverage for small, 2^62 and bignum bounds, dynamic calls, function_clause inputs; also run on BEAM | Table-driven |
| `rand_regression.erl` | Seeded rand against OTP 29 for every algorithm and seed form: uniform, uniform_real, bytes, normal, shuffle and jump draws, exported states, the process dictionary forms, mwc59 and splitmix64 utilities and error reasons; expectations generated by `scripts/generate-rand-regression.escript`; also run on BEAM | Table-driven |
| `math_exp_log_pow.erl` | math:exp/1, log/1 and pow/2: values, overflow and domain errors, badarg for nonnumbers, direct, remote fun and variable module calls; also run on BEAM | Table-driven |
| `float_integer_large.erl` | trunc/1, round/1, ceil/1 and floor/1 on floats beyond 2^63 return the exact integer, through direct, apply and remote fun calls; also run on BEAM | Table-driven |
| `binary_copy.erl` | binary:copy/2: size overflow, unsigned-word count validation, monitored errors, chunked/sub-binary results and dynamic calls; also run on BEAM | Table-driven |
| `binary_copy_scheduler.erl` | binary:copy/2: large and repeated near-chunk copies share a scheduler; strict ordering through single_scheduler/0 with NERA_SCHEDULERS=1 | 4 workloads |
| `binary_split.erl`             | binary:split/2,3 with [global]             | ~8         |
| `binary_split_options.erl`     | binary:split/3 trim, scoped matching (negative/empty windows, match boundaries, duplicate scopes and sub-binaries), invalid options/scopes and binary:split/2,3 partial-byte subjects; direct, apply and fun calls; same fixture on BEAM | Table-driven |
| `binary_split_patterns.erl`    | binary:split/2,3 with a list of patterns: one-element lists, Cowlib's server-sent events line and field splits, longest match at the same offset, non-overlapping global splits, trim_all, a 1,000-line stream and a view into it, apply and fun calls, badarg patterns; also run on BEAM | Table-driven |
| `binary_longest_common_prefix.erl` | Complete proper-list/binary validation, shared/shifted prefixes and dynamic calls | 17 |
| `binary_float.erl`             | Float binary segments (<<X:64/float>>)     | ~6         |
| `binary_float32_rounding.erl`  | Exact bytes for 32-bit float segments at integer rounding midpoints and around BEAM's small-integer limit; also run on BEAM OTP 29 | 8 |
| `binary_float_unsupported_width.erl` | Unsupported literal and unit-scaled float widths compile with warnings: runtime badarg, evaluation order, guard failure, impossible case/head/fun/body/receive patterns and list/binary generators; valid scaled encoding controls; same fixture on OTP 29 | Completion checked |
| `binary_refc.erl`              | Reference-counted large binaries           | ~6         |
| `binary_refc_advanced.erl`     | Advanced refc binary operations            | ~6         |
| `multi_clause_binary_rest.erl` | Multi-clause binary prefix patterns        | ~15        |
| `binary_bits.erl`              | Bit-level binary construction and matching | ~15        |
| `string_prefix_match.erl`      | String prefix binary matching              | ~6         |
| `binary_to_list_domain.erl` | Byte-aligned binary domain, partial heap/refc rejection and bitstring conversion distinction | 100+ |
| `etf_container_bounds.erl` | Impossible counts before reservation, minimal one-byte terms, empty/nested containers and list tails | 20+ |
| `unicode_list_scalar_domain.erl` | Full Unicode scalar domain before narrowing, atoms and string conversions | 20+ |
| `unicode_integer_scalar_domain.erl` | Strict malformed numeric lists; documented OTP 29 truncation difference | 7+ |
| `unicode_encodings.erl` | `unicode:characters_to_binary/2,3`, `characters_to_list/1,2` across latin1, UTF-8/16/32 | 70+ |
| `closure_binary_captures.erl` | Deferred bitstring captures, nested/named closures, GC, process and ETS transfer | 224+ |
| `binary_match_windows.erl` | Shifted/partial matching windows, cursor aliasing and process transfer | 224+ |
| `binary_integer_contracts.erl` | Integer/binary domains, endian widths and dynamic pattern bounds | 800+ |
| `binary_float_bits.erl`        | Float domains, bit windows, all binary16 patterns | 65,536+ |
| `binary_unicode_bits.erl`      | Unicode domains, bit offsets, malformed UTF | 600+       |
| `binary_utf.erl`               | UTF-8/16/32 construction and matching      | ~20        |

### Boolean & Comparison

| Test File            | Feature Category                | Assertions |
|----------------------|---------------------------------|------------|
| `bool_ops.erl`       | and/or/not, andalso/orelse      | ~20        |
| `andalso_orelse_badarg.erl` | `andalso`/`orelse` with a non-boolean left side raise `error:{badarg, Left}` before the right side runs: in and outside `try`, `catch`, `of`, `after`, tail position, funs and comprehension filters; the right side's value stays unchecked; a guard or map pattern key with such a left side just fails, as does any raising map pattern key; also run on BEAM | Table-driven |
| `comparison_ops.erl` | Equality, ordering, mixed types | ~30        |
| `deep_term_ops.erl` | 200,000-level head-nested iolists: both ordering directions, equal-prefix tails, exact ETF bytes, flattened bytes and OTP-derived portable hashes; same fixture on native and BEAM | Full outputs |
| `map_comparison.erl` | Exact recursive map-key ordering, numeric map-value equality, insertion order, comparison operators, sibling key searches and ETS ordered-set identity/order; also run on BEAM | Table-driven |
| `atom_order.erl` | Atoms order by name whatever their creation order: operators, guards, lists:sort/1,2, usort/1, max/1 and min/1, run-time atoms, prefixes across eight bytes, Unicode names, tuples, lists, map keys and values, Cowlib's server-sent event keys, erlang:max/2 and min/2 between types, apply and fun calls, ordered_set iteration; also run on BEAM | Table-driven |
| `max_min_numbers.erl` | erlang:max/2 and min/2 return an argument unchanged, the first when equal: mixed integers and floats, signed zeros, exact comparison above 2^53, 2^60, 2^63 and beyond 64 bits, apply, fun and guard calls; also run on BEAM | 46 |

### Remote calls

| Test File | Feature Category | Assertions |
|-----------|------------------|------------|
| `parenthesized_remote_calls.erl` | Parenthesized module/function positions, computed targets, nested parentheses, static/dynamic controls, tail calls, returned funs, target/argument effects and first exceptions (including `try`); same fixture on BEAM | 27 |

### Control Flow

| Test File             | Feature Category              | Assertions |
|-----------------------|-------------------------------|------------|
| `control_flow.erl`    | Case, begin..end, nested flow | ~15        |
| `maybe_case_exports.erl` | Names bound in every case branch and read later in the same maybe body: plain bodies, cases before/after conditional matches, both branch results, match failures and completion; same fixture on native/BEAM | 9 |
| `maybe_catch.erl` | A bare `catch Expr` starts a `maybe` body; the catch result returns, and a later `?=` can succeed or branch to `else`; also run on BEAM | 3 and stdout |
| `maybe_without_else.erl` | Failed `?=` without `else` returns the first unmatched value in tail position and inside `try`; success and explicit unmatched `else` controls; same fixture on native/BEAM | 6 |
| `if_expr.erl`         | If expressions                | ~15        |
| `branch_export_reads.erl` | Names bound in `begin...end` or every `case`/`if`/`receive` branch, read afterwards: bodies, nested and scrutinee exports, call arguments, `try ... of`, fun-head and generator keys and sizes, construction sizes, guards, captures, later patterns and binary tails; funs in record field defaults; fun heads and generators still shadow, and a comprehension's first generator source keeps its bindings local; a binary tail read in a comprehension source or `maybe` block stays readable after it; a name local to an earlier fun does not stop a later read; a generator source or `catch` operand reads its own exports; a sibling clause, fun clause or receive timeout may reuse the name; also run on BEAM | 71 |
| `nested_case_exports.erl` | All-path nested case bindings used afterward as direct reads, map keys, binary sizes, captures and later partial matches; mixed direct/nested branches, both branches nested, three levels and a matched case result; same fixture on BEAM | 4 input combinations |
| `receive_timeout_bindings.erl` | Names bound in a `receive`'s `after` timeout expression, read after the `receive`: the timeout and message paths, a block timeout, binary tails, later patterns, guards, fun captures and fun-head map keys; also run on BEAM | 6 |
| `exception_basic.erl` | try/catch/throw/error/exit    | ~12        |
| `quoted_catch_classes.erl` | Quoted `throw`, `error` and `exit` catch their own exception class, preserve the reason and let another class fall through; same fixture on native and BEAM | 6 and stdout |
| `nonstandard_catch_classes.erl` | Nonstandard atom classes, including quoted atoms and bare `true`, `false`, `module`, `export` and `import`, let all three exception classes reach the fallback unchanged; also compile with `erlc -Werror` and run `nonstandard_catch_classes:test/0` on BEAM | 39 and stdout |
| `raise_badarg.erl` | raise/3 returns badarg without raising for invalid classes and non-list/improper stacktraces: direct, tail, apply, computed and fun calls; continuation, catch, cleanup preserving the original exception and valid-class controls; same fixture on native and BEAM | Table-driven |
| `raise_stacktrace_arguments.erl` | raise/3 retains supplied argument lists in external frames, a non-leading captured BIF frame, and a monitored rethrow; includes empty and improper argument lists. Run unchanged on native and BEAM. | Table-driven |
| `stacktrace_order.erl` | Innermost function before non-tail callers: current_stacktrace, caught error/throw/exit/badmatch, full and shortened real traces through raise/3, monitored {Reason, Stack} exits and failed gen_server starts; also run on BEAM | Table-driven |
| `stacktrace_depth.erl` | Captured stacktraces keep their 8 innermost frames: caught error/throw/exit/badmatch, catch, raise/3 with a longer real trace, a monitored {Reason, Stack} exit equal to the caught trace, and current_stacktrace; also run on BEAM | Table-driven |
| `throw_stacktrace_line.erl` | The top frame of a `throw/1` stacktrace names the throw call's line: thrown at once, after an earlier call, with the value built on later lines, from a catch clause, in a fun and a comprehension body, caught in the same function, and uncaught from MFA and closure spawns; `erlang:throw/1` and `error/1` controls; also run on BEAM | Table-driven |
| `tail_apply_stacktrace.erl` | Tail `apply/3` and `M:F(...)` keep the source frame and line for `throw/1`, `error/1,2,3` and `exit/1`, including nested apply, a monitored crash, and a compiled tail-call control; also run on BEAM | Completion checked |
| `tail_bif_stacktrace.erl` | Failing tail `apply/3`, nested `apply/3` and `M:F(...)` calls put the native BIF and actual arguments before the Erlang call site and line. Checks the eight-frame limit, the monitored exit reason, and propagation through cleanup and unmatched catch clauses; also run on BEAM | Completion checked |
| `tail_apply_badarg_stacktrace.erl` | Malformed tail `apply/3` operands put `erlang:apply` and the rejected operands before the Erlang call site and exact line. Covers non-atom names, non-list and improper arguments, nested apply in a monitored process, and computed MFA dispatch; also run on BEAM | Completion checked |
| `throw_fun_ref.erl` | `fun erlang:throw/1` builds and, when called, throws its argument: written plain or quoted, with a computed module, as local `fun throw/1`, and called through `apply/2` and `lists:map/2`; also run on BEAM | 6 and stdout |
| `try_of.erl`          | try...of clause               | ~6         |
| `inline_stacktrace_line.erl` | Arithmetic, boolean, map update, send, pattern-match and binary construction failures use the source line after calls or frame reuse, including macro operators and reordered multiline patterns; same fixture on native and BEAM | 22 |
| `try_clause.erl` | Unmatched try-of results raise error:{try_clause, Value}: exact unmatched terms, failed guards, local-catch bypass and after cleanup, with matching and body-exception controls; also run on BEAM | Table-driven |
| `try_catch_bound_vars.erl` | Bound names in try-of and catch class/reason patterns: exact equality, guards, fresh names, binary tails and re-raise; also run on BEAM | Table-driven |
| `try_after_reraise.erl` | `try ... after` as the only handler in its function: the after body runs once when the body, an `of` clause or a catch clause raises, then the same class, reason and stacktrace reach the caller; a normal return keeps the body's value; an exception from the after body replaces the held one, including each migrated arithmetic operator before a later side effect with exactly one cleanup entry; an after body that waits, times out and collects garbage; an uncaught exit; also run on BEAM | Table-driven |
| `catch_expr.erl`      | Catch expression              | ~4         |
| `catch_argument_element.erl` | A bare `catch Expr` as a local, remote, built-in, fun and fun-reference call argument, a last-call argument, and a list, list comprehension body or tuple element; the catch takes the operator expression up to the comma, and earlier arguments keep their values; also run on BEAM | 18 and stdout |
| `catch_error_stacktrace.erl` | Unary catch errors retain the real raising/caller frames and metadata from try/catch, including resumed errors, nested catches and full/shortened/empty real traces supplied to raise/3; normal/throw/exit controls; also run on BEAM | Table-driven |
| `erlang_operator_functions.erl` | Each of the 29 operator functions of the erlang module, such as `erlang:'+'(1, 2)`, `erlang:'=:='/2`, `'++'/2` and `'!'/2`, returns the operator's value or raises its error through a direct call, a guard and comprehension filter, a last call, fun references, `apply/3` and a computed module and function; also run on BEAM | Table-driven and stdout |
| `error_2.erl` | `error/2` and `erlang:error/2` raise `error:Reason` through the auto-imported and qualified names, a tail call, `apply/3`, a fun and a computed module, whatever `Args` holds; the code after the call does not run; `catch` gives `{'EXIT', {Reason, Stack}}`; also run on BEAM | 16 |
| `error_3.erl` | `error/3` and `erlang:error/3` raise `error:Reason` with `error_info` options through direct, tail, apply, fun and computed calls; arbitrary Args/Options, argument evaluation, no continuation after raising, cleanup and catch; also run on BEAM | Table-driven |
| `try_operation_short_circuit.erl` | An operator, unary op, map update, send, spawn, comprehension or `throw` that raises in a `try` body goes to the handler at once: no later send, put, receive or call runs and the first reason is kept, including `catch`, nested `try`, `of`, catch and `after` clauses; a raising guard there still just fails; outside `try`, each migrated arithmetic operator, a failed send or spawn or a `throw` stops the process at once and a map update evaluates every value first; also run on BEAM | Table-driven |

### Pattern Matching

| Test File                       | Feature Category                       | Assertions |
|---------------------------------|----------------------------------------|------------|
| `match_basic.erl`               | Literals, variables, tuples, lists     | ~20        |
| `match_case.erl`                | Case expressions with guards           | ~20        |
| `match_list.erl`                | Cons, exact, nested lists              | ~20        |
| `match_map.erl`                 | Map construction, pattern matching     | ~20        |
| `match_nested.erl`              | Deep nesting, complex patterns         | ~15        |
| `match_number.erl`              | Integer/float/negative matching        | ~15        |
| `match_tuple.erl`               | Arity discrimination, nesting          | ~15        |
| `match_alias.erl`               | Alias patterns (X = Pat)               | ~10        |
| `match_alias_chain.erl`         | Alias patterns in heads/guards/calls   | ~20        |
| `match_in_call.erl`             | LC generator aliases, call-arg patterns| ~12        |
| `match_same_var.erl`            | Repeated-var equality constraints      | ~15        |
| `match_rebind.erl`              | Pre-bound var match + badmatch behavior| ~10        |
| `match_chain_alias.erl`         | `A = B = Expr` chains, every var binds | ~10        |
| `match_call_alias.erl`          | Alias inside function-call argument    | ~8         |
| `match_nested_alias.erl`        | Alias nested inside tuple/list pattern | ~6         |
| `match_pinned_var.erl`          | Bound var equality, badmatch on differ | ~8         |
| `map_bound_value_vars.erl`      | Bound vars as map pattern values: repeated, heads, case, `=`, `?=`, receive; later keys/sizes in `=`/`?=`; bound binary tails as values and keys, and read in one branch; fun/generator shadowing | 75+ |
| `pattern_input_scope.erl` | Outer/earlier-generator map keys and binary sizes in fun/list/binary-comprehension patterns; shadowing, nested captures, captured guards, mismatch skipping, binary tails and earlier segments of the same binary (native/BEAM) | 45 |
| `pattern_clause_inputs.erl` | Prior map keys and sequential binary sizes in function/case/receive/try-of/catch/maybe-else heads and `=`/`?=` matches; completed scrutinee, try-body, RHS and earlier maybe bindings; same fixture on native/BEAM | Completion |
| `generator_size_rebind.erl` | Earlier-generator sizes with later rebinding, exact dynamic/UTF binary ends, filters, later generators and shared pattern callers (native/BEAM) | 34 |
| `map_binary_keys.erl`           | Map ops with binary/tuple/float keys, semantic equality | ~35 |
| `map_update.erl`                | Map update syntax `M#{k => v, k := v}` | ~12        |
| `map_exact_update.erl`          | Map exact update `:=` operator         | ~8         |
| `map_get_bif.erl` | Auto-imported map_get/2, guards, errors, apply and remote fun | 10 |
| `map_key_bif.erl` | Auto-imported/qualified is_map_key/2; positive/negated guards, exact keys, badmap, apply and fun references; maps:is_key badmap; cow_ws guard; also run on BEAM | Table-driven |
| `map_size_badmap.erl` | map_size/1, erlang:map_size/1 and maps:size/1: sizes up to 100 keys, `{badmap, Term}` for 16 non-maps (binary tail included), apply/dynamic/fun calls, guards in heads, `case` and `if`, negated and `orelse` guards, guard alternatives; also run on BEAM | Table-driven |
| `undervar_convention.erl`       | `_Var` binding, repeated variables     | ~10        |
| `test_repeated_var_pattern.erl` | Repeated variables enforce equality    | ~6         |

### Guards

| Test File            | Feature Category                        | Assertions |
|----------------------|-----------------------------------------|------------|
| `guard_basic.erl`    | Type tests, comparisons in guards       | ~25        |
| `guard_bifs.erl`     | BIF calls in guards (abs, length, etc.) | ~20        |
| `guard_sequence.erl` | Guard conjunction/disjunction           | ~15        |
| `is_tuple_guard.erl` | is_tuple/is_float subtype check, thoas clause ordering | ~40 |

### Functions & Closures

| Test File                 | Feature Category                       | Assertions |
|---------------------------|----------------------------------------|------------|
| `fun_simple.erl`          | Basic anonymous fun usage              | ~6         |
| `fun_closure.erl`         | Closure capture and invocation         | ~8         |
| `fun_catch_class.erl` | Bound catch-class-only captures: class matches and mismatches, nested/named funs, comprehension helpers, fun-head shadowing and fresh-class controls; same fixture on native and BEAM | Completion checked |
| `fun_equality.erl` | Same-expression closure equality, numeric/exact captures, distinct code, nested/named funs, dictionary/map/ETS keys, GC and message copies; same fixture on native and BEAM | Table-driven |
| `fun_errors.erl`          | Fun error handling                     | ~6         |
| `fun_foldl.erl`           | Higher-order foldl                     | ~4         |
| `fun_higher_order.erl`    | map/filter with funs                   | ~8         |
| `fun_is_function.erl`     | is_function/1,2 type tests             | ~8         |
| `fun_multi_clause.erl`    | Multi-clause anonymous funs            | ~6         |
| `fun_nested.erl`          | Nested anonymous funs                  | ~6         |
| `fun_pattern_capture.erl` | Pattern matching in fun heads          | ~6         |
| `fun_pattern_complex.erl` | Complex fun patterns                   | ~8         |
| `fun_ref.erl`             | fun name/arity references              | ~6         |
| `fun_remote_ref.erl`      | fun M:F/A remote references            | ~6         |
| `fun_with_lc.erl`         | Funs combined with list comprehensions | ~4         |
| `closure_deep_copy.erl`   | Deep copy of closures in messages      | ~4         |
| `fun_suite.erl`           | Port of OTP compiler fun_SUITE         | ~40        |
| `tail_call_closure_wrapper.erl` | Tail-call trampoline through wrapper, chained, try/catch | ~30 |

### Lists & Strings

| Test File                | Feature Category                     | Assertions |
|--------------------------|--------------------------------------|------------|
| `list_append.erl`        | ++ and -- operators                  | ~15        |
| `lists_prefix.erl`       | `lists:prefix/2` in property discovery, exact equality, empty lists and improper-tail short-circuiting; also run on BEAM | 17 |
| `lists_member_exact.erl` | lists:member/2 exact equality: integer/float and signed-zero distinctions, compound terms, separately constructed equals, empty/later matches and direct/apply/dynamic/fun calls; numeric key-search controls; also run on BEAM | Table-driven |
| `lists_member_badarg.erl` | lists:member/2 raises badarg for non-lists and improper tails reached before a match; early matches, improper list elements, numeric near-misses and long lists through direct/apply/dynamic/fun calls; also run on BEAM | Table-driven |
| `list_comprehension.erl` | Basic LC, filters, pattern gen       | ~8         |
| `comprehension_leading_filter.erl` | Leading and filter-only list/binary comprehensions: boolean results, short-circuit order, list/binary sources, captures, bitstrings and exceptions; same fixture on native and BEAM | Table-driven |
| `comprehension_guard_filter.erl` | Guard-expression list/binary filters skip raising elements: map_size, arithmetic, compound guards, leading/filter-only forms, record defaults, nested list/binary generators, call resolution, captures and ordinary error controls; same fixture on native and BEAM | Table-driven |
| `comprehension_filter_bindings.erl` | Filter-bound names read by later sources, map keys, binary sizes, filters, closures and templates across list/binary generators; shadowing, deferred tails, outer resumption and evaluation traces; same fixture on native and BEAM | Completion checked |
| `lc_nested.erl`          | Nested list comprehension generators | ~8         |
| `lc_bad_generator.erl`   | List generators over non-lists and improper tails raise `{bad_generator, Term}`: atoms, numbers, tuples, maps, binaries, funs, tails after filters and pattern skips, inner and outer generators, binary comprehensions; side-effect traces, uncaught exits and valid sources; also run on BEAM | 37 |
| `lc_bad_filter.erl`      | Filters that are not guard tests and return neither `true` nor `false` raise `{bad_filter, Value}`: the reported send, values of every type, list and binary comprehensions and generators, inner, outer, later and leading filters, record updates, `andalso`/`orelse`, `case` and blocks; guard-test filters still skip; side-effect traces, `try` bodies, `catch` and uncaught exits; also run on BEAM | Table-driven |
| `string_as_list.erl`     | String operations, comparison        | ~12        |
| `string_codepoints.erl` | Non-ASCII expressions, full octal escape range, adjacency, list operations, patterns and Unicode format padding; also run on BEAM | 28 |

### Records

| Test File            | Feature Category                    | Assertions |
|----------------------|-------------------------------------|------------|
| `record_basic.erl`   | Record create/update/access/pattern | ~15        |
| `record_quoted_name.erl` | Field access `R#'Rec'.fld` and update `R#'Rec'{...}` on records named by quoted atoms: after a variable, a parenthesized expression and another field access, an escaped name, a quoted field name and guards; also run on BEAM | 16 and stdout |
| `record_badrecord.erl` | Field access `Expr#rec.fld` and update `Expr#rec{...}` on another record, a tuple of the wrong size or a value that is not a tuple raise `{badrecord, Value}`: nested access, `catch`, update values computed first, guards, comprehension guard filters and uncaught exits; also run on BEAM | Table-driven |
| `record_nested_patterns.erl` | Cowboy-style map/record nesting, aliases, mismatches, repeated bindings and string-prefix tails | 20+ |
| `record_update_order.erl` | Written-order field values before the base, including when evaluation raises; also run with `erlc` and `record_update_order:test/0` on BEAM | 5 traces and results |
| `include_record.erl` | -include with record definitions    | ~4         |

### Recursion & TCO

| Test File            | Feature Category                | Assertions |
|----------------------|---------------------------------|------------|
| `recursion.erl`      | Factorial, fibonacci, list ops  | ~20        |
| `tail_recursion.erl` | TCO stress test, state machines | ~8         |
| `tco_mutual.erl`     | Mutual tail call optimization   | ~4         |

### Preprocessor

| Test File                    | Feature Category                  | Assertions |
|------------------------------|-----------------------------------|------------|
| `preproc_define.erl`         | -define/-undef object-like macros | ~8         |
| `preproc_file.erl`           | ?FILE as the source path, directly and through a substituting macro; also runs on BEAM | 2 |
| `preproc_function_macro.erl` | Function-like macro expansion     | ~6         |
| `preproc_ifdef.erl`          | -ifdef/-ifndef/-else/-endif       | ~8         |
| `preproc_predefined.erl`     | ?MODULE, ?LINE and ?MODULE_STRING in expressions, adjacent strings, binaries, patterns and a substituting macro; also run on BEAM | ~9 |
| `preproc_quoted_module.erl`  | ?MODULE in a module declared with a quoted name: expressions, patterns, remote calls, fun references, `apply/3` and `register/2`; also run on BEAM | ~9 |
| `preproc_quoted_macro.erl`   | Object-like and function-like macros defined with quoted names, including an escaped name; also run on BEAM | 2 |

Run `nera test preproc_file` for the native regression. To check the spelling
of a bare source argument on either engine, run these from the repository root:

```sh
probe=$(mktemp -d)
cp tests/preproc_file.erl "$probe/"
nera="$PWD/target/release/nera"
(
    cd "$probe" &&
    "$nera" build preproc_file.erl -e preproc_file:test -o native &&
    test "$(./native)" = 'preproc_file_ok preproc_file.erl' &&
    erlc preproc_file.erl &&
    test "$(erl -noshell -eval 'ok = preproc_file:test(), halt().')" = 'preproc_file_ok preproc_file.erl'
)
result=$?
rm -rf "$probe"
test "$result" -eq 0
```

### Process Management

`nera test process_info` checks the same `registered_name` results as BEAM:
`[]` for an unnamed process in the single-item form, `{registered_name, []}`
inside the list form, and no item in the all-info form. It also checks a named
worker before exit and queries its PID immediately after the matching `DOWN`.
The all-info, scalar, list and empty-list forms must all return `undefined`
without polling for process table removal, and invalid items still raise
`badarg`. To run the fixture on BEAM, clear the `-eval` process's `trap_exit`
flag so it starts in the same state as the native test process:

```sh
(
  set -e
  beam_dir=$(mktemp -d)
  trap 'rm -r "$beam_dir"' EXIT
  erlc -o "$beam_dir" tests/process_info.erl
  erl -noshell -pa "$beam_dir" -eval 'process_flag(trap_exit, false), ok = process_info:test(), halt().'
)
```

Both engines must complete with `process_info_ok`.

Run `nera test monitor_registered_name` to check `monitor/2` with both local
name forms. Run the same assertions on BEAM:

```bash
(
  beam_dir=$(mktemp -d)
  trap 'rm -rf "$beam_dir"' EXIT
  erlc -Wall -o "$beam_dir" tests/monitor_registered_name.erl
  erl -noshell -pa "$beam_dir" -eval 'ok = monitor_registered_name:test(), halt().'
)
```

Both engines must complete with `monitor_registered_name_ok`.

| Test File                   | Feature Category                   | Assertions |
|-----------------------------|------------------------------------|------------|
| `self_send.erl`             | Self-send message passing          | ~4         |
| `selective_receive.erl`     | Selective receive (mailbox scan)   | ~6         |
| `receive_after.erl`         | Receive with timeout               | ~4         |
| `receive_timeout_domain.erl` | `after` values outside `infinity` and 0..4294967295: a matching queued message is received first, including selective receive and inside `try`; with no match, `error:timeout_value` at once, queued messages kept, no wait for a later sender, and as an uncaught exit; an error in the `after` expression or earlier in a `try` body comes first; valid boundaries; also run on BEAM | Table-driven |
| `receive_nested_after.erl` | Receive directly in an after body: delayed messages, own timeout, earlier values, tail position, deeper nesting and successive inner receives; also run on BEAM | 5 scenarios |
| `receive_nil_message.erl`   | The message `[]` is received like any other: first, middle and last in the mailbox, `[]` patterns and guards, `after 0` and no `after`, selective receive skipping it, and a waiting process woken by it; later messages still arrive; also run on BEAM | ~21 |
| `send_order_between_processes.erl` | Messages one process sends another arrive in the order they were sent: four senders each stream 100,000 numbers to their own receiver, and 2,000 bursts of three come back from an echo process in order; also run on BEAM | 3 |
| `process_dict.erl`          | put/get/erase/get_keys             | ~10        |
| `process_dict_exact_keys.erl` | put/get/erase exact numeric and compound keys, signed zeros, equal reconstructed keys, missing lookup/removal, replacement/erase returns, dictionary contents and direct/qualified/dynamic/fun calls; also run on BEAM | Table-driven |
| `process_dict_get_keys.erl` | get_keys/1 exact value filtering, auto-import/qualified/dynamic/fun calls, dictionary preservation, arbitrary keys, updates/erase and Ranch child-state lookup; also run on BEAM | Table-driven |
| `process_flag_basic.erl`    | process_flag(trap_exit, true)      | ~4         |
| `exit_self.erl` | Fatal `exit(self(), Reason)` stops before later effects, catch handlers or after bodies: kill with either trap setting, untrapped normal and other term reasons, direct/apply/computed/fun/tail calls and receive resumption; trapped non-kill messages, a pending self-normal signal across disabling trapping, external normal and ordinary/already-trapped EXIT tuple provenance controls; same fixture on BEAM | Table-driven |
| `process_info.erl` | `process_info/1,2`, including `registered_name` for live processes, `undefined` immediately after `DOWN`, and `badarg` for invalid items; also run on BEAM | Live and exited PID queries |
| `reference.erl`             | make_ref, is_reference             | ~6         |
| `scheduler_yield.erl`       | Preemptive yield in tight loops    | ~4         |
| `spawn_link_basic.erl`      | spawn_link/1,3                     | ~6         |
| `spawn_monitor_basic.erl`   | spawn_monitor/1,3                  | ~6         |
| `spawn_bif.erl` | MFA spawn/3, spawn_link/3 and spawn_monitor/3 of erlang BIFs: normal returns, child badarg and exit reasons, child-local state, suspension, nested apply, copied argument lifetime, caller validation, previously omitted BIF dispatch (including raise/3 exit reasons), external funs and BEAM's per-helper arity errors; same fixture on native and BEAM | Table-driven |
| `link_basic.erl`            | Process links and EXIT signals     | ~8         |
| `link_normal.erl`           | Normal exit through links          | ~4         |
| `unlink_basic.erl`          | Process unlink                     | ~4         |
| `unlink_self.erl` | `unlink(self())` returns `true` and the caller continues; same fixture on native and BEAM | Completion checked |
| `monitor_basic.erl`         | A monitor installed on a live child receives the child's exit reason after the child is told to stop | 1 scenario |
| `monitor_self.erl` | `monitor(process, self())` returns fresh references without registering a monitor or sending a `'DOWN'`; same fixture on native and BEAM | Completion checked |
| `monitor_registered_name.erl` | Both local name forms report `{Name, node()}` in `'DOWN'`, with `noproc` when missing and the original process's exit reason after rebinding; cancellation, self-monitoring, and `process_info/2`; same fixture on native and BEAM | Completion checked |
| `uncaught_error_exit.erl` | Uncaught errors send `{Reason, Stacktrace}` in monitor `'DOWN'` and trapped-link `'EXIT'` messages: closure/MFA spawn, runtime errors, tuple reasons, resumed errors, link cascade, saved/empty traces; explicit exits, normal return and caught errors unchanged; also run on BEAM | Table-driven |
| `uncaught_throw_exit.erl` | Uncaught throws send `{{nocatch, Value}, Stacktrace}` in monitor `'DOWN'` and trapped-link `'EXIT'` messages: closure/MFA spawn, tuple values, thrown `normal` and `kill`, rethrown, unmatched and `try ... after` throws, resumed throws, link cascade, saved/empty traces; caught throws still end normally; also run on BEAM | Table-driven |
| `monitor_noproc.erl`        | A monitor installed after a witness confirms the child's exit receives `noproc` | 1 scenario |
| `demonitor_basic.erl`       | `demonitor/1` removes a live monitor before the child exits, leaving only the witness active | 1 scenario |
| `demonitor_options.erl` | demonitor/2: flush an already queued DOWN, preserve other messages and order, report removal with info, combine options and reject invalid lists; same assertions on BEAM | Table-driven |
| `timer_many.erl`            | Multiple concurrent timers         | ~6         |
| `timer_cancel_on_msg.erl`   | Timer cancellation on message      | ~4         |
| `many_pending_timers.erl` | 50,000 pending start_timer/send_after timers in one program; short timers among them still fire in deadline order; every cancel returns the time left; also run on BEAM | ~4 |
| `exit_code_spawn_crash.erl`     | Exit code after spawn crash            | ~4         |
| `entry_process_exit.erl` | A caught `exit/1` and an uncaught `exit/1` confined to a child leave the executable quiet and successful. The crash-report script also runs the abnormal atom, abnormal tuple and `normal` cases as entry points. | 5 scenarios |
| `process_flag_fullsweep.erl`    | process_flag(fullsweep_after, N)       | ~4         |
| `garbage_collect_bif.erl` | Real garbage_collect/0 suspension, local/dictionary/mailbox roots and dynamic calls | ~9 |
| `gc_deep_nesting.erl` | An iolist, tuple, map and closure chain nested 200,000 levels deep survive requested and allocation-driven collections with every level intact; completion marker; also run on BEAM | ~10 |
| `copy_deep_nesting.erl` | An iolist, tuple, map and closure chain nested 200,000 levels deep sent to another process and back and captured in spawned funs; the iolist, tuple and map stored in a `set` ETS table and read back by lookup, `tab2list/1` and from another process; a 200,000-level iolist as a key found with an equal term; every level checked; completion marker; also run on BEAM | ~20 |
| `max_heap_size.erl` | Integer/map max_heap_size kills allocating workers; completion marker | 2 kills |
| `max_heap_size_map.erl` | Default-policy size maps, nominal error_logger=true, previous flags and errors | ~13 |
| `hibernate_basic.erl`           | erlang:hibernate/3 wake on message     | ~4         |
| `spawn_opt_basic.erl`           | spawn_opt/2 link, monitor, heap opts   | ~8         |

### Registered Processes

| Test File                 | Feature Category                       | Assertions |
|---------------------------|----------------------------------------|------------|
| `register_basic.erl`      | register/whereis/unregister lifecycle  | ~6         |
| `register_send.erl`       | Send messages to registered names      | ~4         |
| `register_process.erl`    | Register spawned workers, auto-cleanup | ~8         |
| `register_errors.erl`     | Registration error cases               | ~6         |
| `register_registered.erl` | registered/0 BIF                       | ~4         |
| `register_reuse.erl`      | Re-register after process death        | ~4         |
| `register_self_send.erl`  | Self-send via registered name          | ~4         |
| `register_freed_before_signal.erl` | A dead process's name is free when its `'EXIT'` or `'DOWN'` arrives: normal exit, own reason, trapped link, `exit(Pid, kill)` and link cascade, 500 rounds each; a supervisor restarts its named child 100 times; also run on BEAM | 7 |
| `send_name_node.erl` | `{Name, Node} ! Msg` with the local node delivers to a registered process, another or itself, in order; it drops the message without an error for a name nobody registered, inside and outside `try`, and for a name whose process has exited; the send evaluates to Msg; a plain message and a tuple built in the send; on a node that is not distributed, a send to another node is dropped; other tuple destinations and an unregistered bare name are still `badarg`; also run on BEAM | Table-driven |

### Cross-Module & Dynamic Dispatch

| Test File           | Feature Category                 | Assertions |
|---------------------|----------------------------------|------------|
| `xmod_basic.erl`    | Basic cross-module calls         | ~4         |
| `xmod_bidir.erl`    | Bidirectional cross-module calls | ~4         |
| `xmod_multi.erl`    | Multi-module linking             | ~4         |
| `dynamic_apply.erl` | apply/3, fun M:F/A               | ~8         |
| `apply_export_visibility.erl` | Unexported callbacks raise `error:undef` through apply/3, variable module/function calls, tail calls and remote funs; exported overloads, local private calls, local funs, their metadata and `export_all` callbacks still work; `spawn_link/3`, `spawn_monitor/3`, `spawn_opt/4` and an `erlang:hibernate/3` wake of an unexported callback exit with `undef` in the child, and the wake reaches a BIF; static calls, a static tail call, static remote funs and `spawn/3` reach functions only `export_all` exports, with or without an `-export` list; helpers `_apply_export_all.erl` and `_apply_export_all_only.erl`; same fixture on native and BEAM | Completion checked |
| `apply_improper_args.erl` | apply/3 and apply/2 raise `error:badarg` without calling the function when Args is not a list or has an improper tail: built-in, compiled and unknown functions, error/2, computed names, tail calls, nested apply, remote funs, `fun erlang:apply/2,3`, wrong-arity funs, non-funs and spawned processes; proper lists still call the function; also run on BEAM | Table-driven |

### IO & Formatting

| Test File           | Feature Category                    | Assertions |
|---------------------|-------------------------------------|------------|
| `io_format.erl`     | io:format with ~w, ~p, ~s, ~n       | ~5         |
| `io_format_printable_binary.erl` | Exact `~p` output for printable Latin-1 binaries alone and in lists and tuples, escapes, a sub-binary, numeric fallbacks and `~w`/`~lp` controls; same fixture on native and BEAM | 15 cases and stdout |
| `io_format_printable_list.erl` | Exact `~p` output for printable Latin-1 lists: escapes, the printable range edges, numeric fallbacks for other codes, improper lists and non-integers, nesting in lists, tuples and maps, and `~tp`/`~lp`/`~w` controls; same fixture on native and BEAM | 33 cases and stdout |
| `io_format_depth_printable_list.erl` | Exact `~P` output for printable Latin-1 lists: written whole at depths above 1 and as `[...]` at depth 1, numeric fallbacks, nesting in lists, tuples and maps, and `~tP`/`~lP`/`~W` controls; same fixture on native and BEAM | 26 cases and stdout |
| `float_text.erl` | BEAM float text for ~w/~p and float_to_list/1,2: shortest notation boundaries, signed and padded exponents, option ordering, rounding, size limits, badarg, direct/apply/fun calls and stdout completion; runs unchanged on native and BEAM | Table-driven |
| `float_to_binary_text.erl` | BEAM exponent text for float_to_binary/1,2: signed exponents of at least two digits by default and with `{scientific, N}`, direct/apply/fun calls and stdout completion; runs unchanged on native and BEAM | Table-driven |
| `float_conversion_options.erl` | OTP 29 options for float_to_list/2 and float_to_binary/2: fixed-decimal rounding and compact text, option precedence, precision narrowing, length limits and badarg; direct/apply/fun calls run unchanged on native and BEAM | Table-driven |
| `io_lib_format.erl` | io_lib:format/2 directives          | ~8         |
| `io_format_atom_quoting.erl` | Atoms quoted as OTP writes them under ~w, ~p, ~W and ~P: uppercase, empty and punctuated names, reserved words, escapes, Latin-1 letters, characters above 255 with and without ~t, nesting, field widths; io:format output matches; also run on BEAM | 36 |
| `io_concurrent.erl` | Concurrent io:format from processes | ~4         |
| `file_io.erl`       | file:read_file/1, file:write_file/2 | ~6         |
| `file_dynamic_exports.erl` | `file:read_file/1`, `write_file/2`, `list_dir/1` and `get_cwd/0` through tail and non-tail `erlang:apply/3` calls, external funs, and as the function `spawn_link/3`, `spawn_monitor/3` and `spawn_opt/4` start, with `spawn/3` starting `write_file/2`; a spawned function, a spawned fun and an `erlang:hibernate/3` wake whose last call is `write_file/2` exit normally; `erlang:function_exported/3` for each; also run on BEAM from an empty directory, since it creates and removes five directories in its working directory | 3 call paths, 4 spawn calls, 3 last-call processes, 6 export checks |

Run the printable binary regression after rebuilding the native runtime and compiler:

```sh
./target/release/nera test io_format_printable_binary -j 1 --timeout 30
work=$(mktemp -d)
erlc -o "$work" tests/io_format_printable_binary.erl
# The stdout line must end in io_format_printable_binary_ok.
erl +S 1 -noshell -pa "$work" -eval 'ok = io_format_printable_binary:test(), halt().'
rm -rf "$work"
```

The printable list regressions `io_format_printable_list` and
`io_format_depth_printable_list` run the same way and must print
`io_format_printable_list_ok` and `io_format_depth_printable_list_ok`.

### Sockets

| Test File                 | Feature Category                          | Assertions |
|---------------------------|-------------------------------------------|------------|
| `tcp_line_close.erl` | On the reactor path, peer close discards an incomplete last line on an active `{packet, line}` socket. A complete preceding line arrives before `tcp_closed`; no further socket message is already queued. Covers `{active, true}` and `{active, once}` armed before sending or after peer close; also runnable on BEAM | 4 cases |
| `tcp_recv_fin.erl` | A clean peer FIN returns `{error, closed}` to a raw passive zero-timeout poll and to a waiting `gen_tcp:recv(Socket, 0)`; native reactor builds and BEAM only | 2 cases |
| `tcp_parked_send.erl` | A backpressured send keeps its wait beside a receive, a second send or the send's own `send_timeout`: the receive gets the peer's bytes at once, the peer reads both sends whole and in order, and every caller gets its answer; native reactor builds and BEAM only | 3 cases |
| `tcp_recv_close.erl` | Local socket close wakes a pending raw `gen_tcp:recv(Socket, 0)` with `{error, closed}`; also run on BEAM | Pending local close |
| `tcp_recv_line.erl` | Passive zero-length `gen_tcp:recv/2,3` keeps CRLF, LF and empty lines, retains a partial line across a poll and a measured finite wait, discards an unfinished tail at close, and wakes a waiting reader on line completion or local close; also runnable on BEAM | 4 cases |
| `tcp_recv_line_limit.erl` | Passive line reads accept exactly 300,000 bytes, reject larger lines without returning a prefix, and preserve the rejected bytes for a raw read | Boundary and recovery |
| `tcp_line_terminator.erl` | An active `{packet, line}` socket delivers each line with its `"\r\n"` or `"\n"`: `{active, once}` armed before the data arrives and while it is waiting, then a passive recv of the rest; `{active, true}` with several lines and empty lines in one write, and lines split across writes, one between `"\r"` and `"\n"`; a partial line completed by a later write; also run on BEAM | 5 cases |
| `tcp_line_partial.erl` | Bytes of a line already read by an active `{packet, line}` socket start the next line after `{active, false}`: re-armed with `{active, once}`, read by a passive recv after `{active, once}` or `{active, true}`, read over two activations, and re-armed before the line ends; re-armed while still armed, just after the line ends (on ten connections); a later line arrives without the old start; after `{packet, raw}` a passive recv returns the start first; peer close still drops the unfinished line; also run on BEAM | 9 cases |

### OTP Behaviours

| Test File                | Feature Category                       | Assertions |
|--------------------------|----------------------------------------|------------|
| `gen_server_basic.erl`   | gen_server start_link/call/cast/info   | ~12        |
| `gen_server_cast_missing_name.erl` | `gen_server:cast/2` returns `ok` when a local name is unregistered; tests bare atoms on Nera and BEAM (`erlc -DSTOCK_OTP`), plus `{local, Name}` on Nera | 2 native, 1 BEAM |
| `gen_server_missing_name.erl` | `gen_server:call/2,3` to an unregistered local name exits with `{noproc, {gen_server, call, Args}}`; `Args` contains the name and request, plus the timeout only for `call/3`; also run on BEAM | 2 cases |
| `supervisor_basic.erl`   | Supervisor one_for_one restart         | ~8         |
| `proc_lib_start_timeout.erl` | Finite/zero proc_lib:start_link/5 timeouts, child termination despite trap_exit, caller survival, unrelated mailbox preservation and startup signal cleanup; finite/infinite acknowledgement and finite pre-ack crash; same fixture on BEAM | Real processes |
| `proc_lib_init_crash.erl` | proc_lib:start_link/3,5: error/exit/throw before init_ack returns BEAM's `{error, Reason}` to trapping callers and exits non-trapping linked callers; normal pre-ack termination, no startup EXIT/DOWN residue, unrelated messages preserved, both init_ack forms, metadata and post-ack links; same fixture on BEAM | Table-driven |
| `gen_server_init_crash.erl` | gen_server:start_link/3,4, start/3 and supervisor:start_link/2,3 when init/1 raises, exits, throws, returns `{error, Reason}` or a bad value, when supervisor flags are invalid and when the name is taken: `{error, Reason}` for a caller trapping exits, no leftover `'EXIT'`/`'DOWN'`, name freed, a linked caller that does not trap exits exits with Reason; init/1 returning or throwing `ignore` gives `ignore`; also run on BEAM | 64 |
| `gen_server_thrown_return.erl` | A value thrown by `handle_call/3`, `handle_cast/2` or `handle_info/2` is its return value: thrown `{reply, ...}` answers the caller, `{noreply, ...}` keeps the server and its new state, `{stop, ...}` stops it through `terminate/2` with that reason; a value thrown by `terminate/2` keeps the stop reason; a call answered by a server that then stops leaves no `'DOWN'` behind; an error still ends the server; also run on BEAM | 32 |
| `gen_server_callback_crash.erl` | When `handle_call/3`, `handle_cast/2` or `handle_info/2` raises an error, exits or returns a value `gen_server` does not accept, `terminate/2` runs with the state from before the callback and `{Reason, Stacktrace}`, the exit reason or `{bad_return_value, Value}`; the server exits with the callback's error and stack trace, its exit reason or `{bad_return_value, Value}`, and a caller of `gen_server:call/2` exits with it; an `undef` raised inside an exported `handle_info/2` is such an error; an exception raised by `terminate/2` becomes the exit reason; also run on BEAM | 13 cases |
| `gen_server_termination_report.erl` | Native stderr shows OTP's generic termination report for abnormal stops, callback failures, bad returns, failed `terminate/2` and a trapped parent exit. Checks exactly eight report headers, message/state, reason and a waiting call client's stack, with four ordinary stop paths adding none; also run on BEAM. | 12 trigger cases |
| `gen_server_report_redaction.erl` | Modern `format_status/1` takes precedence and can redact message, state and reason; legacy `format_status/2` can redact state. An invalid or crashing modern hook withholds raw report fields, and the monitor still receives the original reason. | 4 trigger cases |
| `gen_server_report_budget.erl` | A shared cache tree and a long printable state are truncated in `gen_server` reports, while an ordinary cache summary is preserved with its escapes. The uncaught diagnostic also truncates an oversized reason. Monitors receive the original reasons. | 4 trigger cases |
| `gen_server_no_handle_info.erl` | A `gen_server` whose module does not export `handle_info/2` keeps running with the same state when it gets a message that is not a call or a cast, without running `terminate/2`, and empties its mailbox; both engines log an "Undefined handle_info" warning for each message, which the fixture does not read; also run on BEAM | 1 server, 2 messages |
| `gen_server_stop_and_timeout.erl` | Stop replies follow cleanup, call errors retain their original arguments, and unrelated and callback-tagged mail survives; covers immediate, named, infinite and deferred success, server exit, finite self-call, and 100 forced late replies with no stale mail or monitors. The same fixture runs on OTP 29.0.5. | 10 scenarios |
| `local_monitor_alias.erl` | Native-only supported `monitor/3` subset, dynamic dispatch, `!` and `send/2,3` return values, fused tuples, FIFO, self and dead monitors, closed or inactive reference drops, and scheduler classification of pending exit signals | 5 scenarios |
| `supervisor_child_start.erl` | supervisor:start_link/2,3 when a child's start returns `{error, Reason}`, a value that is not a start result, raises, exits, throws or is a gen_server whose init/1 crashes: `{error, {shutdown, {failed_to_start_child, Id, Reason}}}` with OTP's Reason, later children not started, earlier ones stopped, name freed, no leftover `'EXIT'`/`'DOWN'`, a linked caller that does not trap exits exits with it; a child returning or throwing `ignore` and a child supervisor returning `ignore` do not fail the start, and the children after them start; a failed restart tried again and counted against the restart limit, then `shutdown`; a restart returning `ignore` keeps the supervisor running; also run on BEAM | 48 |
| `supervisor_shutdown.erl` | How a one_for_one supervisor stops: when its parent exits (normally or not) or sends it `shutdown`, with the parent's reason, while another process's exit signal is ignored; before it exits, after its parent stops it, past its restart limit or when a child fails to start, it stops its running children one by one, the last started first, by their shutdown setting (`brutal_kill`, a timeout followed by a kill for a child that traps exits and ignores them, `infinity` for a child supervisor, which stops its own children), skipping a child that is not running and not waiting for one that already exited; an invalid child spec gives `{start_spec, Error}` before any child starts; a `gen_server` that traps exits runs `terminate/2`, which is optional, and stops with its parent's reason, while another process's exit signal, or its starter's when started without a link, reaches `handle_info/2`; helper module `_supervisor_shutdown_server.erl`; also run on BEAM | 76 |
| `supervisor_temporary_children.erl` | PID-based start, enumeration and removal of temporary children, independent child death, parallel shutdown and forced termination after a finite deadline; same fixture on BEAM | Completion checked |
| `sup_test_worker.erl`    | Supervised worker process              | ~4         |
| `application_start_ignore.erl` | application:start/1 when the application's start/2 returns the `ignore` of its top supervisor: `{error, {bad_return, {{Mod, start, [Type, Args]}, ignore}}}` as on BEAM (checked there with an `.app` file); helper module `_ignored_app.erl` | 1 |
| `error_logger_basic.erl` | error_logger info/error/warning smoke test | 6 |
| `error_logger_format.erl` | Exact message bodies, printed by the default logger handler on stdout, for Unicode, dynamic integer fields, float precision, term depth, ignored arguments and invalid formats; checked against OTP 29 | 4 |
| `error_logger_map_format.erl` | `info_msg`, `warning_msg`, `error_msg` and `io:format` print the same order and separators for short maps with built-in atom and integer keys; also run on BEAM | 4 output bodies |
| `logger_macros.erl` | `?LOG_*` macros at arities 1 to 3 and `?LOG/2..4`, `?LOCATION` metadata with the invocation line, `logger:allow/2`, lazy fun messages and report callbacks; helper module `_logger_capture.erl`; also run on BEAM by `scripts/test-logger.py` | Output compared |
| `logger_setup.erl` | Primary and handler configuration, level and module-level filtering, process metadata and its priority, primary and handler filters, `get_*` readers; also run on BEAM | Output compared |
| `logger_handlers.erl` | Handler add/remove/change callbacks, failing handlers and filters removed, handler order by id; also run on BEAM | Output compared |
| `logger_default_h.erl` | Default handler single-line output, `error_logger` forwarding into logger, format errors; also run on BEAM | Output compared |
| `logger_formatter_time.erl` | `logger_formatter` time offsets, templates, depth and size limits; also run on BEAM under a fixed time zone | Output compared |

`python3 scripts/test-logger.py` builds every `tests/logger_*.erl` natively
and compiles it for OTP, runs both under `TZ=Europe/Paris`, and requires the
same stdout and exit status. It exits 77 when `erl` or `erlc` is missing.

`python3 scripts/test-timed-call-poll.py` runs the compiled timeout branch
with a reply admitted just before revocation. A disposable instrumented
runtime controls the interleaving, and a second native build with only the
final receive removed must fail. Run it after building the release compiler.

Run the log map regression on native Nera and OTP 29. On BEAM, flush the
logger and compare the four message bodies with the fixture's expectations,
without comparing report headers:

```sh
./target/release/nera test error_logger_map_format -j 1 --timeout 30
(
    set -e
    work=$(mktemp -d)
    trap 'rm -rf "$work"' EXIT
    fixture=tests/error_logger_map_format.erl
    erlc -o "$work" "$fixture"
    erl +S 1 -noshell -pa "$work" -eval \
        'ok = error_logger_map_format:test(), ok = logger_std_h:filesync(default), halt().' \
        > "$work/beam.log" 2>&1
    sed -nE 's/^%% EXPECT(_STDERR)?: //p' "$fixture" | LC_ALL=C sort > "$work/expected"
    grep '^map ' "$work/beam.log" | LC_ALL=C sort > "$work/actual"
    diff -u "$work/expected" "$work/actual"
)
```

### ETS

| Test File        | Feature Category                      | Assertions |
|------------------|---------------------------------------|------------|
| `ets_basic.erl`  | ETS new/insert/lookup/delete/tab2list | ~15        |
| `ets_give_away_recipient.erl` | Self, non-PID and exited recipients raise `badarg` without changing the owner or sending a self-notification; the original owner's exit frees the table name. PIDs encoded with a different node or creation cannot alias a live local recipient. Run `test(beam)` on OTP 29, where those PIDs decode but the transfer is rejected. | Completion checked |
| `ets_file2tab_compat.erl` | Opens default-format OTP 29 dumps made with and without a node name, restoring the rows and table options but not the old owner or heir. The named-node fixture was written by `ets:tab2file/2` after loading the original sample on a non-listening named node and setting a live heir. Also run on BEAM. | Two dumps and a missing-file check |
| `ets_poolboy_queries.erl` | Exact checkout/monitor reference matching, numeric binding order, tuple projections and lifetime after deleting the table; direct and dynamic calls on native and BEAM | Completion checked |
| `ets_keypos.erl` | ETS keypos and named tables           | ~8         |
| `ets_heir.erl` | Live heirs inherit ownership, contents and GC-safe gift data before EXIT/DOWN for named/unnamed tables of all four types; normal, reason, kill and cascade exits; dead/self/none heirs, explicit deletion, legacy options, manual transfer and 100 concurrent heir exits; same fixture on BEAM | 32 transfers + lifecycle cases |
| `ets_freed_before_signal.erl` | A dead owner's named table can be recreated at the first EXIT or DOWN: normal exit, own reason, trapped link, kill and link cascade, 500 rounds each; a supervised gen_server creates it on each of 100 restarts; also run on BEAM | 5 exit paths + supervisor |
| `ets_stored_fun.erl` | A fun stored in ETS (at the top of a row, nested in a list, tuple and map, after `update_element/3`) or `persistent_term` by a process that then exits or collects garbage keeps its captured list, binaries, tuple, map, float, bignum and inner fun when looked up and called; a fun read by `tab2list/1` or `persistent_term:get/1` still works after the table or term is deleted; completion marker; also run on BEAM | ~16 |
| `ets_stored_bitstring.erl` | Non-byte-aligned heap/refc bitstrings, sub-byte values and extracted tails stored in ETS or `persistent_term` survive writer exit/GC; boxed `update_element/3` replacements and copying reads remain intact after table deletion or term erasure; completion marker; same fixture on BEAM | 4 lifetime scenarios |
| `ets_bitstring_keys.erl` | Partial-bitstring bag duplicate suppression; copied direct/list/tuple keys in hash-backed tables for lookup, membership, insert_new, boxed updates, counters, deletion and forward/backward traversal; copied values as persistent_term keys; significant bits and exact lengths remain distinct; completion marker; same fixture on BEAM | Table-driven |
| `ets_structural_keys.erl` | Separately built map, float and big integer keys in set, bag and duplicate_bag tables, including nested terms and maps built in reverse order; misses for distinct keys including equal-valued integers and floats; completion marker; same fixture on BEAM | 24 hits + 24 misses |
| `ets_named_table_return.erl` | ets:new/2 with `named_table` returns the name (Cowboy's `?MODULE = ets:new(?MODULE, [named_table, ...])`): every table type, apply, variable module and fun calls; a table without `named_table` does not take the name, and creating or deleting one leaves a named table with the same atom reachable; the name is released by ets:delete/1; a table created in another process is reached by its name; also run on BEAM | Table-driven |

### Stdlib

| Test File          | Feature Category              | Assertions |
|--------------------|-------------------------------|------------|
| `lists_bifs.erl`   | lists module BIF functions    | ~12        |
| `lists_stdlib.erl` | lists module Erlang functions | ~15        |
| `lists_delete.erl` | OTP 29 deletion: first exact match, misses, improper tails, argument errors and a long prefix; same fixture on BEAM | 10 |
| `lists_keysort.erl` | Stable Nth-element tuple sorting, numeric-equal and mixed-type keys, odd/even equal-key runs, long input, every ternary key list through length 5, argument errors and direct/apply/dynamic/fun calls; same fixture on BEAM | Table-driven |
| `lists_sort_stable.erl` | Stable sort/1 and sort/2: equal elements keep input order, including integer/float equals, nested equals and descending funs; usort/1 keeps the first of equal elements; long input, every ternary key list through length 6, and direct/apply/dynamic/fun calls; completion marker; same fixture on BEAM | Table-driven |
| `lists_merge_usort.erl` | usort/2, merge/2, merge/3, keymerge/3 and ukeysort/2: the calls that failed to build, OTP's documentation examples, the first list's elements first among equals, the first of equal elements kept, integer/float equals, descending funs, lists merged with `[]`, OTP's argument errors, every ternary key list through length 5, long input, and direct/apply/dynamic/fun calls; completion marker; same fixture on BEAM | Table-driven |
| `lists_key_numeric.erl` | keydelete/3, keyreplace/4 and keystore/4 numeric equality, nested and map-valued keys, first-match/order/miss behavior, skipped non-tuples/short tuples, invalid positions and direct/apply/dynamic/fun calls; also run on BEAM | Table-driven |
| `lists_key_argument_errors.erl` | OTP 29 argument errors: keyreplace/4 and keystore/4 `function_clause` for non-tuple replacements; keyfind/3, keymember/3 and keysearch/3 `badarg` for positions below 1, non-integers and integers from 2^59, and for non-lists and improper tails reached before a match; largest valid position; hits before an improper tail; direct/apply/dynamic/fun calls; also run on BEAM | Table-driven |
| `maps_stdlib.erl`  | maps module functions         | ~12        |
| [`integration/thoas/`](integration/thoas/) | thoas JSON library encode/decode roundtrip (requires `nera deps get`) | ~30 |

### Type/Spec Attributes

| Test File             | Feature Category              | Assertions |
|-----------------------|-------------------------------|------------|
| `type_spec_attrs.erl` | -type/-spec attribute parsing | ~4         |

### Import resolution

`import_resolution.erl` and `import_resolution_global.erl` exercise selective/global
suppression, explicit imports and erlang guard reimports, local fun references,
throw overrides and optimized-name shadowing. Both carry explicit completion
markers and run on Nera and OTP 29.0.4. `scripts/test-import-resolution.py --nera
./target/release/nera` compares CLI semantic fixtures with OTP, including rejected
suppressed calls, illegal guards, clash warnings and unavailable native targets.
`python3 scripts/update-otp-auto-imports.py --check` independently compares the
committed catalogue with the pinned OTP abstract code.

### Compiler Diagnostics

| Test File                      | Feature Category                                       | Assertions      |
|--------------------------------|--------------------------------------------------------|-----------------|
| `branch_export_warnings.erl` | Later reads of case/if/receive bindings, nested branches, patterns, timeouts and captures; comprehension/maybe continuations and RHS key/size inputs; unread, generator-shadowed and fun-local controls; shared with warning analysis and run on BEAM | Exact unused diagnostics and completion |
| `pattern_expr_warnings.erl` | Map-key and binary-size reads, including earlier segments in clause/body-match patterns; real unused-value controls; shared with warning analysis and run on BEAM | Exact diagnostics and completion |
| `andalso_unsafe_binding.erl` | Reject a later read of a name bound only in the right operand of `andalso`, with OTP's unsafe-variable diagnostic | (compile error) |
| `orelse_unsafe_binding.erl` | Reject a later read of a name bound only in the right operand of `orelse`, with OTP's unsafe-variable diagnostic | (compile error) |
| `unresolved_call.erl`          | Expected compile error for missing module              | (compile error) |
| `record_undefined_pattern.erl` | Expected compile error for an undefined record pattern | (compile error) |
| `pattern_input_fun_key_unbound.erl` | Reject a map key supplied only by a sibling fun argument | (compile error) |
| `pattern_input_fun_size_unbound.erl` | Reject a binary size supplied only by a sibling fun argument | (compile error) |
| `pattern_input_list_unbound.erl` | Reject a list-generator key supplied only by its own pattern | (compile error) |
| `pattern_input_binary_unbound.erl` | Reject a binary-generator size supplied only by a later segment | (compile error) |
| `pattern_input_record_unbound.erl` | Reject a same-head map key in an unused record-default fun | (compile error) |
| `pattern_clause_head_key_unbound.erl` | Reject a map key supplied only by a sibling function argument | (compile error) |
| `pattern_clause_head_size_unbound.erl` | Reject a binary size supplied only by a sibling function argument | (compile error) |
| `pattern_clause_case_unbound.erl` | Reject a same-head map key in a case clause | (compile error) |
| `pattern_clause_receive_unbound.erl` | Reject a same-head map key in a receive clause | (compile error) |
| `pattern_clause_of_unbound.erl` | Reject a same-head map key in a try-of clause | (compile error) |
| `pattern_clause_catch_unbound.erl` | Reject a map key supplied only by the catch class | (compile error) |
| `pattern_clause_else_unbound.erl` | Reject a same-head map key in a maybe-else clause | (compile error) |
| `pattern_clause_match_unbound.erl` | Reject a same-pattern map key in a body match | (compile error) |
| `pattern_clause_maybe_match_unbound.erl` | Reject a same-pattern map key in a maybe-body match | (compile error) |
| `pattern_clause_condmatch_unbound.erl` | Reject a same-pattern map key in a conditional match | (compile error) |

`crates/nera/tests/record_default_variables.rs` runs both `nera check` and
`nera build` on unused record defaults containing a binding or a bare variable.
It requires a semantic error even with `--no-warnings` and verifies that build
never emits an object. The warning-analysis tests own the expression and local
scope cases; `branch_export_reads.erl` retains native coverage for legal fun-local
bindings in record defaults.

### "Programming Erlang" Adapted Tests

Tests adapted from Joe Armstrong's *Programming Erlang* (1st and 2nd editions),
covering sequential and concurrent patterns:

| Test File                       | Feature Category                     | Assertions |
|---------------------------------|--------------------------------------|------------|
| `jaerlang2_geometry.erl`        | Tuple pattern matching, arithmetic   | ~4         |
| `jaerlang2_fac.erl`             | Recursive factorial                  | ~4         |
| `jaerlang2_convert.erl`         | Temperature conversion               | ~4         |
| `jaerlang2_mylists.erl`         | Custom list functions                | ~6         |
| `jaerlang2_fib.erl`             | Fibonacci sequence                   | ~4         |
| `jaerlang2_qsort.erl`           | Quicksort with list comprehensions   | ~4         |
| `jaerlang2_bool.erl`            | Boolean logic patterns               | ~4         |
| `jaerlang2_guards.erl`          | Guard sequences and tests            | ~6         |
| `jaerlang2_counter_tuple.erl`   | Stateful counter with tuples         | ~4         |
| `jaerlang2_try.erl`             | Exception handling patterns          | ~6         |
| `jaerlang2_for.erl`             | For-loop via recursion               | ~4         |
| `jaerlang2_shop.erl`            | Shopping list operations             | ~6         |
| `jaerlang2_perimeter.erl`       | Perimeter calculation patterns       | ~4         |
| `jaerlang2_lists.erl`           | List utility patterns                | ~6         |
| `jaerlang2_odds_evens.erl`      | Partition lists into odds/evens      | ~4         |
| `jaerlang2_area_server.erl`     | Area server with message passing     | ~4         |
| `jaerlang2_counter_msg.erl`     | Counter with message passing         | ~4         |
| `jaerlang2_counter_timeout.erl` | Counter with receive timeout         | ~4         |
| `jaerlang2_every.erl`           | Periodic message patterns            | ~4         |
| `jaerlang2_stimer.erl`          | Simple timer process                 | ~4         |
| `jaerlang2_flush.erl`           | Mailbox flush patterns               | ~4         |
| `jaerlang2_priority.erl`        | Priority receive patterns            | ~4         |
| `jaerlang2_on_exit.erl`         | on_exit handler with links           | ~4         |
| `jaerlang2_pmap.erl`            | Parallel map using spawn             | ~4         |
| `jaerlang2_keep_alive.erl`      | Keep-alive process with restart      | ~4         |
| `jaerlang2_link_exit.erl`       | Link and exit signal handling        | ~4         |
| `jaerlang2_ring.erl`            | N-process message ring               | ~4         |
| `jaerlang_area_server.erl`      | Area server (1st edition)            | ~4         |
| `jaerlang_clock.erl`            | Clock process with ticks             | ~4         |
| `jaerlang_counter.erl`          | Counter process (1st edition)        | ~4         |
| `jaerlang_links.erl`            | Link/exit patterns (1st edition)     | ~4         |
| `jaerlang_name_server.erl`      | Named server pattern                 | ~4         |
| `jaerlang_server.erl`           | Generic server pattern (1st edition) | ~4         |
| `jaerlang_server2.erl`          | Enhanced server pattern              | ~4         |

### Helper Modules (not run directly)

| File                     | Used By          |
|--------------------------|------------------|
| `_xmod_math.erl`         | `xmod_basic.erl` |
| `_xmod_converter.erl`    | `xmod_bidir.erl` |
| `_xmod_string_utils.erl` | `xmod_multi.erl` |

**Total: ~1192+ assertions across 166 test modules (+ 3 helper modules)**

## Adding New Tests

1. Create `feature_name.erl` in this directory
2. Module name must match filename
3. Export `test/0` returning `ok`
4. Use `id(I) -> I` to prevent constant folding
5. Use pattern matching for assertions: `Expected = actual_call()`
6. Add `%% SKIP: reason` as first line if the feature is known-broken

### Base64 list decoding

`base64_default.erl` checks the arity-one defaults against BEAM: RFC vectors,
standard alphabet, padding, binary/list input, whitespace, errors and dynamic
calls. Both new arities retain the existing Rust-backed arity-two paths.

`base64_list_decode.erl` checks the public list path against the same expected
values/errors on BEAM, while `base64_native_decode.erl` also proves the internal
binary and list BIFs exist. `base64_list_fairness.erl` checks progress on large
list data, whitespace and errors. Run the following for the exhaustive direct
BEAM list corpus and strict single-scheduler checks:

```sh
python3 scripts/test-base64.py --nera /absolute/path/to/nera
python3 scripts/test-base64-scheduler.py --nera /absolute/path/to/nera
```

The list corpus is in `scripts/fixtures/base64_list_corpus.erl`. It supersedes
the frozen pre-native list error semantics without changing the historical
benchmark module. Fairness assertions are about progress, not a bound on GC or
allocator latency.

## Behaviour traces against BEAM

`sys_gen_server.erl`, `gen_event_basic.erl`, `alarm_handler_basic.erl`,
`gen_statem_basic.erl`, `supervisor_strategies.erl` and `sys_special_process.erl`
print `tag: value` trace lines. `scripts/compare-beam-trace.sh NAME` builds a
test natively with the working-tree stdlib, runs the same module on BEAM
(`erl` on the path) and diffs the normalised lines (pids masked).

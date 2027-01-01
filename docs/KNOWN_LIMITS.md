# Known limits of Nera

Scope: the published **0.1.2 maintenance release**. Nera is **experimental**. This page
lists what does not work, what is unverified and what behaves differently from
Erlang/OTP, so you can decide whether Nera fits before you try it.

Nera is not a drop-in replacement for the BEAM. Everything here describes native
compilation and execution. Passing `nera check`, or using the editor plugins,
does not mean a program runs.

## What "experimental" means

- No compatibility promise. Language, command-line, `nera.toml` and runtime
  behaviour can change between releases without a deprecation period.
- Wrong results and hangs are still being found. Compare important output with
  the BEAM before relying on it.
- GitHub labels an unsuffixed tag such as `v0.1.2` a full release and a tag
  such as `v0.1.2-experimental` a prerelease. Neither label changes Nera’s
  experimental status before 1.0.
- Do not use Nera for production services yet.

## Platforms

| Platform | State |
| --- | --- |
| macOS arm64 | Native validation target; the release workflow runs native archive checks before it publishes. |
| Linux x86-64 GNU | Native validation target; the release workflow runs native archive checks before it publishes. |
| macOS x86-64, Linux arm64 GNU | Cross-built only; no native archive validation. |
| Windows x86-64 MSVC | [Unsigned experimental ZIP](WINDOWS_CROSS_COMPILE.md), published in 0.1.2; the release workflow runs native archive checks before it publishes. No installer, Windows arm64, MinGW or Unix reactor parity. |

CI runs on pull requests. A `v*` tag starts the Release workflow; it publishes
only after the tag matches the workspace version and all package jobs pass.
See [RELEASE.md](RELEASE.md).

## Libraries and applications

See [COMPATIBILITY.md](../COMPATIBILITY.md) for each result with its version,
platform and scope.

- **Cowboy (HTTP server): scoped plain-HTTP and HTTPS hello tested.** Cowboy
  2.23.0, Ranch 2.5.0 and Cowlib 2.24.0 start a plain-HTTP and an HTTPS
  listener, serve the tested requests over TLS 1.2 and TLS 1.3 and stop both
  listeners on macOS arm64, matching BEAM. This uses deferred undefined calls,
  none of them in `ssl`. Broader HTTP/1.1 behavior, HTTP/2, client
  certificates, production TLS, full upstream coverage and other platforms
  remain unverified. See the
  [scoped result](../COMPATIBILITY.md#cowboy-plain-http-and-https-hello--2026-12-29).
  A working plain-HTTP Cowboy service gates the public announcement, not
  experimental releases.
- **Cowlib:** 2.22.0 builds and runs natively. `nera check` reports no errors
  and the [`examples/cowlib_demo`](../examples/cowlib_demo) project makes 85
  calls across all 25 modules without an exception. Small map literals now
  register new atom keys by name, but Nera does not reproduce BEAM's full atom
  loading order. In the canonical demo comparison with OTP, `Set-Cookie`
  attributes and HTTP/2 pseudo-headers still come out in another byte order
  (equivalent when sorted).
  Cowlib's upstream `cow_cookie` and `cow_date` EUnit suites pass natively on
  2.22.0 (157/157 and 27/27, as on BEAM). Cowlib's seeded date property
  passes natively, with the same 6,000 trials as on BEAM. The other upstream
  suites were last run on the 2.20.0 pin.
- **Passive TCP echo:** the example is included. Its Gate 1 matrix passed on
  Linux x86-64 at the v0.1.2 commit. Gates 1 to 4 have since passed for this
  example at `2ed8c73`, with Gate 3 passing the agreed service-fit budgets
  ([production roadmap](PRODUCTION_ROADMAP.md#where-things-stand)). Those results
  are for the example service, not a release, so the release still does not
  qualify the Linux pilot, and it guarantees no restart latency, soak result or
  throughput.
- **Poolboy:** the [pinned 1.5.2 lifecycle](../COMPATIBILITY.md#poolboy-152-worker-lifecycle) passes on macOS arm64; full upstream and OTP compatibility are not established.
- **Thoas** (JSON) passes its recorded checks. **PropEr** passes a scoped probe.
- **OneCached:** worked in early runs, which have not been revalidated.

## Missing or partial OTP

- **Standard OTP coverage:** of 1,432 probed OTP functions called by 41 widely used
  libraries, 382 are missing from `nera check`, and 13 libraries resolve fully.
  The largest remaining gaps are tooling modules such as `erl_syntax` and `cover`
  (207 functions), other OTP applications (114, including 67 `mnesia` functions in
  two libraries, outside the planned parts), core BIFs and runtime (27) and
  distribution (27). Every library reaches its call check. See the
  [coverage report](../COMPATIBILITY.md#otp-coverage--2027-01-01)
  and the [OTP coverage track](PRODUCTION_ROADMAP.md#otp-coverage-track).
- **`gen_tcp`:** a finite `accept/2` timeout polls every 1 to 10 ms, and a
  `connect/4` caps each attempt by its deadline, but a name lookup under way at the deadline finishes in the background.
- **`proc_lib`:** `spawn/2`, `hibernate/3`, `init_fail/2` and `set_label/1` are
  missing.
- **`application`:** `nera build` registers the specification of each
  application it compiles (`src/*.app.src`, else `ebin/*.app`, for the project
  and each `--deps-dir` application); `{vsn, git}` and similar values are kept
  as written and `modules` is not filled in. Besides `get_env/1`, `get_all_env/1`, `get_key/2`,
  `set_env/3`, `load/1`, `loaded_applications/0` and `which_applications/0,1` are
  missing.
- **`crypto`:** `hash/2` and `strong_rand_bytes/1` plus `mac/4`, `macN/5`,
  `pbkdf2_hmac/5`, `hash_equals/2`, `exor/2`, `bytes_to_integer/1`, `mod_pow/3`,
  `rand_uniform/2`, `supports/0`, `crypto_one_time/4,5`, `crypto_one_time_aead/6,7`,
  `crypto_init/4`, `crypto_update/2`, `generate_key/2,3`, `compute_key/4`,
  `sign/4,5` and `verify/5,6` work for HMAC over MD5, SHA-1 and SHA-2, AES
  CBC, CTR, CFB128, ECB and GCM, ChaCha20-Poly1305, ECDH and ECDSA on P-256,
  P-384 and P-521, Ed25519, X25519, and RSA PKCS#1 v1.5 and PSS. `mac/3` is
  defined but only raises, as every OTP type that takes no digest is
  unsupported. Other algorithms (SHA-3, RIPEMD, CMAC, DES, RC4, Ed448, X448,
  DH, SRP, brainpool and binary curves) raise `notsup` or OTP's `badarg`, and
  `crypto_final/1`, `hash_init/1` and the other streaming hash calls are
  missing. `supports/0` lists only what works, which is far fewer entries than OTP's and in a different order; its `kems` list is empty where OTP 29.1.3 lists ML-KEM, since there are no KEM calls. Not supported, so callers that need them fail: `mac(poly1305, ...)`
  and raw ChaCha20 (jose's XChaCha20-Poly1305 path), because aws-lc-rs exposes
  neither. Limits: GCM needs a 12-byte IV; ChaCha20-Poly1305 takes the 16-byte
  tag only, where OTP also accepts shorter ones; streaming ciphers cover CTR,
  CBC and ECB without padding (not CFB), and the state is an opaque native
  resource that holds the key and is released, with the key wiped, when the last process, message or table row holding it is gone; `{digest, D}` messages are not signed or
  verified; RSA signing needs the full eight-part key. RSA PSS needs an
  explicit `rsa_pss_saltlen` of `-1` (the digest length, which jose uses) or a
  length of 0 to 65535 that the key and digest leave room for; OTP's default and `-2` choose or detect the length,
  which aws-lc-rs cannot do, so they raise `notsup` when signing and when
  verifying. An MGF1 digest other than the signing digest raises `notsup`.
  ECDSA signs and verifies with SHA-224, SHA-256, SHA-384 and SHA-512 on
  P-256, P-384 and P-521; it also verifies SHA-1 on P-256 and P-521 only.
  Keys are integers or binaries, never iodata. RSA keys are generated at 2048,
  3072 or 4096 bits with exponent 65537. `pbkdf2_hmac/5` and RSA key generation
  run on the scheduler, so a very high iteration count (a SCRAM server can ask
  for one) blocks other processes until it ends. `pbkdf2_hmac/5` refuses an
  iteration count or key length above 2^31-1 with OTP 29.1.3's `Must be <=
  INT_MAX`, before it allocates or derives anything. Error terms, file names
  and line numbers follow OTP 29.1.3, whose C line numbers differ from other
  releases; `tests/crypto_nera_limits.erl` holds the cases where Nera
  deliberately differs and is not run on a BEAM.
- **`public_key`:** OTP 29.1.3's own modules run on Nera. `crypto:private_encrypt/4`
  and signing a `{digest, D}` message raise notsup, so `public_key:sign/3,4` of a
  digest and the RSA private-key encrypt of `public_key:encrypt_private/2` fail.
  OAEP needs the label digest to equal the MGF1 digest. ML-DSA, ML-KEM and
  SLH-DSA records and ASN.1 codecs are bundled but no crypto exists behind them.
  `cacerts_get/0` on Windows is untested because no Windows machine ran it. On
  macOS the `public_key` application value `security_program` replaces
  `/usr/bin/security`, which tests use as a stand-in. The CMS, CMP and CRMF ASN.1
  modules are not bundled.
- **`ssl`:** `connect/2,3,4`, `send/2`, `recv/2,3`, `setopts/2`,
  `getopts/2`, `close/1,2`, `shutdown/2`, `controlling_process/2`, `peername/1`,
  `sockname/1`, `peercert/1`, `negotiated_protocol/1`,
  `connection_information/1,2`, `getstat/1,2`, `versions/0`, `cipher_suites/2,3`,
  `filter_cipher_suites/2`, `str_to_suite/1`, `suite_to_str/1`,
  `suite_to_openssl_str/1`, `format_error/1` and `start/0,1` and `stop/0` run on
  rustls with aws-lc-rs. The server adds `listen/2`, `transport_accept/1,2`,
  `handshake/1,2,3`, `handshake_continue/3` and `handshake_cancel/1`.
  `handshake_continue/2` is not provided. Differences from OTP:
  - Server `handshake/2,3` accepts only a socket from `transport_accept`; it
    cannot upgrade a `gen_tcp` socket. Server `certs_keys`, `sni_fun`,
    `sni_hosts` and `honor_cipher_order` options are accepted but ignored.
  - The `{handshake, hello}` extension map reports `sni` and `alpn` only;
    other OTP ClientHello fields are not exposed. The pause buffers at most
    256 KiB and rejects a TLS record larger than 18 KiB. `setopts/2` and
    `getopts/2` are not provided while paused. A listener refuses changes to
    reading options; an accepted transport rejects `setopts/2` and `getopts/2`
    with `notsup_on_transport_accept_socket`, as OTP does.
  - Only TLS 1.2 and TLS 1.3 are offered, with the nine ECDHE and TLS 1.3 AEAD
    suites `cipher_suites(all, 'tlsv1.3')` lists. No RSA key exchange, DHE,
    CCM, SRP, PSK or CBC suites; no renegotiation, no session tickets stored
    between connections, no OCSP or CRL checks, no `{password, _}` for an
    encrypted key file, no `{keep_secret, _}`.
  - Certificates are checked by rustls' webpki: a certificate needs a subject
    alternative name and the server-auth key usage, a CA certificate cannot be
    the server's own certificate, and the common name is never used for the
    host check. A rule rustls cannot apply is refused, so a connection never
    succeeds while skipping it: `connect`, `listen` and `handshake` return
    `{error, {options, Option}}` for `verify_fun`, `depth`, `crl_check` (other
    than `false`), `crl_cache`,
    `partial_chain`, `cert_policy_opts`, `signature_algs`,
    `signature_algs_cert` and a non-empty `customize_hostname_check`. The standard HTTPS host name rules
    always apply.
  - A TLS error reaches the caller as `{tls_alert, {Alert, Text}}` with OTP's
    alert names; the text names no OTP source line. A host given as an IP
    address sends no SNI, where OTP sends the address; the certificate is
    still checked against the address. With `{server_name_indication, disable}`
    or a connected socket and no host the name is not checked, as in OTP.
  - A raw read and an active message carry one TLS record, so `{active, once}`
    and `{active, N}` count records. OTP may join records that arrive
    together into one message; the bytes and their order are the same.
  - `shutdown(Socket, write)` is a half-close, as in OTP: the socket stays
    readable, so `recv/2,3`, `setopts/2` and active messages keep working, and
    the peer's close arrives as `{ssl_closed, Socket}` or `{error, closed}`. A
    send after it returns `{error, closed}` and ends the connection. Nera sends
    `close_notify` before it closes the TCP write side; OTP closes it without
    one. A TLS 1.2 peer may answer `close_notify` by closing at once.
    `shutdown(Socket, read)` ends the connection, as in OTP, and
    `shutdown(Socket, read_write)` sends `close_notify` and ends it; later reads
    and sends return `{error, closed}`. `close(Socket, {NewOwner, Timeout})`,
    which would hand the TCP socket back after a TLS downgrade, returns
    `{error, {not_supported, tls_downgrade}}` and leaves the socket as it was.
  - A call that does not finish by its deadline (five seconds for control calls,
    the timeout of a `recv`) returns `{error, timeout}` and, if it had not
    started, never takes effect later. The `send_timeout` set through `ssl` is kept, reported by `getopts` and applied to the TCP socket: a write a stalled peer holds longer than that returns `{error, timeout}` and, because part of a TLS record may already be on the wire, ends the connection. A send queued longer than that is refused with `{error, timeout}` before it writes. A receive whose time ran out while the connection was busy leaves the data for the next read. `close(Socket, Timeout)` that cannot finish in time
    stops the connection process, closes the transport and returns
    `{error, timeout}`.
  - Options, the order of the reading options and the native TLS configuration
    (a key that does not match its certificate, for one) are checked before a
    socket is opened or a caller's socket is touched, so a `connect` refused for
    them leaves a connected socket open and unchanged. A transport failure or a
    failed handshake still closes it.
  - Records that arrive together with a damaged one are delivered first; the
    error follows.
  - `connection_information/1` reports `protocol`, `session_resumption`,
    `selected_cipher_suite` and `server_name_indication`.
  - `{packet, _}` for `ssl` sockets takes `raw`, `0`, `1`, `2`, `4`, `line` and
    the HTTP types. A line longer than
    `packet_size` is cut there, as with `gen_tcp`; OTP's `ssl` refuses it.
  - A connection is one process that owns the TCP socket. A `send/2` to a peer
    that has stopped reading blocks that process, so the connection stops
    reading until the send completes.
  - `ssl`, `public_key` and `asn1` still count as started applications.
- **Distributed Erlang** (`net_kernel`, `node/0`, remote spawn, `rpc`): not
  implemented. Nera runs single-node programs.
- **Hot code upgrade and code loading:** not supported. Every module is linked
  into the program: `code:load_file/1` reports a linked module as loaded and a
  missing one as `{error, nofile}`, while `code:load_binary/3` returns
  `{error, badfile}` even for valid BEAM code. `code:delete/1` cannot unload a
  linked module and returns `false`; `code:get_object_code/1` returns `error`
  because native programs contain no BEAM object code. Search paths are kept
  for path queries but cannot make modules loadable. `code:which/1` answers
  `preloaded` for a linked module and `non_existing` otherwise, and
  `code:lib_dir/1,2` and `priv_dir/1` look for `lib/App[-Vsn]` beside the
  executable. `erlang:is_builtin/3` uses the OTP 29 builtin catalogue; a
  `true` result does not mean Nera implements that function.
- **`erlang:function_exported/3`:** recognizes compiled Erlang exports, the
  native socket functions in `gen_tcp` and `inet`, and the native
  `file:read_file/1`, `write_file/2`, `list_dir/1` and `get_cwd/0`. Other
  native functions, such as `lists:reverse/1`, are not reported as exports.
- **`supervisor`:** supports `one_for_one` and temporary `simple_one_for_one`
  children. `start_child/2`, `terminate_child/2` and `which_children/1` support
  that dynamic strategy only. Other restart strategies and map specs are not
  supported. `count_children/1`, `delete_child/2` and `restart_child/2` are
  missing.
- **`proc_lib`:** `start_link/3,5` reports a child dying before `init_ack`,
  and `start_link/5` honors finite timeouts, but still ignores spawn options.
- **`application`:** a native program reads no `.app` file at run time. An
  application is described by the specification the build registered, by
  `application:load({application, App, Keys})`, which replaces it, or is found
  through its `App_app` callback module. A loaded specification without `mod`
  is a library application. `stop/1` calls the callback's `stop/1` but does not
  shut down the supervision tree.
- **`init:restart/0`:** restarts the compiled entry inside the same native
  process after invoking application stop callbacks, terminating remaining
  processes and clearing persistent terms. Linked native code cannot be
  unloaded, and application stop failures do not prevent the restart.
  OTP boot scripts and restart options are not supported.
- **Expression scanning:** `io:scan_erl_exprs/3` uses Nera's compiler lexer
  for files and standard input, so it supports the compiler's token subset,
  expects UTF-8 input, and can report different lexical errors from OTP;
  malformed input can be consumed through EOF before an error is returned.
  File scanning reads one byte at a time and may be slow on large inputs.
  Process-backed I/O devices receive the standard `get_until` request.
  Buffered standard-input text is private to the calling process.
- **`re`:** runs on a Rust engine that has lookaround and backreferences but
  not all of PCRE. `$` without `multiline` matches only at the very end, and
  newline, `bsr` and match-limit options are ignored. Compiled patterns are
  `{re_pattern, ...}` tuples holding the source, not PCRE bytecode.
- **ETS:** `ets:match/2`, `select/2`, `select_delete/2`, `match_object/2`,
  `match_delete/2`, `select_count/2` and `match_spec_run/2` accept nested
  patterns and the full guard syntax. Flat heads without guards run natively;
  the rest scan a snapshot, and `ets:take/2`, `delete_object/2` and
  `update_counter/4` with a default are not atomic. `select_replace/2` uses a
  snapshot with atomic per-object replacement; its key-preservation validation
  supports a subset of OTP match specs, and a conflicting `duplicate_bag` row
  is skipped. The `ms_transform` rewrite handles common `ets:fun2ms/1` forms,
  but not all OTP match-spec syntax; untranslated calls raise `badarg`. Default
  `tab2file/2` and `file2tab/1` use OTP disk-log framing, limited to Nera's
  supported external-term types for rows. Like OTP, the reader does not restore
  the old table identifier, owner, or heir, even for dumps from another node.
  `ets:setopts/2` accepts one heir option at a time. `ets:new/2` without
  `named_table` and a successful `ets:whereis/1` return integer table identifiers
  where BEAM returns references.
- **Process ports:** `open_port/2` supports `spawn` and `spawn_executable`,
  binary or byte-list output, `exit_status`, `stderr_to_stdout`, `use_stdio`,
  `stream`, and the `args`, `cd` and `env` options. Other settings, including
  `eof`, packet and line framing, are rejected. Port commands queue in memory
  without OTP's busy-port backpressure. `port_info/2` reports an approximation
  for memory use, and TCP sockets and files are not included in `ports/0`.
  Closing a port drains queued input and lets its child finish, but the output
  pipe remains open until the child next writes or closes it; a program relying
  on an immediate broken pipe can behave differently from OTP. On Windows,
  `{spawn, Command}` runs through `cmd.exe /C`, whereas OTP starts the command
  directly, so shell operators such as redirection differ. Port terms in the
  external term format are limited to the local node. The
  port message protocol (`Port ! {Owner, {command, Data}}` and close messages)
  is not supported; use `port_command/2` and `port_close/1`.
- **Sockets:** `gen_tcp:listen/2` accepts an IPv4 tuple, `loopback`, or `any`
  in `{ip, Address}`. Without `ip` it still binds all IPv4 interfaces. A
  `{port, P}` option in the list takes precedence over the port argument.
  `{backlog, N}` sets the listen queue on every backend, up to the kernel's
  own limit (`net.core.somaxconn` on Linux, `kern.ipc.somaxconn` on macOS).
  Without it the queue is 128, where BEAM's default is 5. A negative `N`
  asks for 0 and a value above the C `int` range for its maximum; BEAM
  instead keeps the value's low 16 bits.
  `{active, N}` follows OTP's counter on the Unix reactor and on Windows;
  a target that is neither Unix nor Windows does not build. It adds to a running
  count, delivers that many messages, then sends `{tcp_passive, Socket}` and
  leaves the socket passive. `{active, once}` and `{packet, line}` work: an active
  socket keeps each complete line's `"\r\n"` or `"\n"`. The Unix reactor
  and Windows MSVC backend both deliver continuously with `{active, true}`,
  discard an incomplete line at peer close, and retain an active partial
  line for the next read when switching modes. On Windows, an immediate raw
  poll can recover the retained prefix after switching to passive mode.
  `{send_timeout, Ms}` bounds each `gen_tcp:send/2` on the Unix reactor
  and on Windows. A send that times out may have written part
  of its data, and the rest is dropped; BEAM keeps it queued for the peer.
  `send_timeout_close` reads `false` and has no effect. A timeout above the
  32-bit range is kept as given, where BEAM keeps only its low 32 bits.
  `{exit_on_close, Bool}` works as in OTP: with the default, true, a read that
  sees the peer's end closes the socket, and a later send returns
  `{error, closed}`. A passive read leaves it unconnected, as on BEAM: a later
  receive returns `{error, enotconn}`, and `inet:setopts/2` and
  `inet:getopts/2` work on the options the socket keeps. When one `setopts`
  call holds an active mode and `{exit_on_close, Bool}`, the new value decides
  whether the active mode ends the socket wherever it stands in the list;
  BEAM applies the list last to first, so only a value after the active mode
  does. On BEAM a send already waiting when the read sees the end is answered
  `{error, closed}` and the next one `{error, enotconn}`; Nera answers the
  next one `{error, closed}` as well.
  `inet:setopts/2` still accepts some well-typed options without applying
  them, including `{raw, _, _, _}` and system-dependent options such as
  `priority` and `keepidle`. It stores `show_econnreset`, `read_ahead` and
  `high_msgq_watermark` for readback only: they do not change reset delivery,
  read-ahead or queue limits. BEAM can also apply part of a list before
  rejecting an encoded option such as `tclass` on IPv4; Nera rejects that
  list before applying it.
  On Mio, a local close completes parked exact receives and backpressured sends
  with `{error, closed}` even if the peer stays open. On Windows, waiting
  passive accepts and receives, sends and connects park on the readiness
  thread `gen_udp` uses, which scans every waiting socket on each turn and
  reads active sockets the same way; on Mio a waiting connect parks on the
  reactor. On both, a connect to a name looks the name up on a bounded
  blocking I/O pool first. In
  `{packet, line}` mode a passive `gen_tcp:recv/2,3` with length zero returns
  one complete line.
  A positive length still requests that many bytes; BEAM rejects it with
  `{error, einval}`.
- **Sockets, files and resolver:** `gen_udp` is passive and IPv4 only, and
  `inet:port/1` does not accept a UDP socket (use `inet:sockname/1`). Name
  lookup is IPv4 through the system resolver. `file:script/1` does not
  evaluate. `gen_udp` waits on one readiness thread on Unix and Windows (a descriptor poll, `poll` or `WSAPoll`); only a platform with neither retries every 1 to 10 ms.
- **Process aliases:** only `monitor(process, Pid, [{alias, demonitor}])`
  for local PIDs is implemented. Finite `gen_server` calls, including `call/2`,
  drop standard replies sent after revocation. This does not suppress messages
  sent directly to the caller PID or remove duplicates already admitted.
  Standalone aliases, other monitor-alias modes, distributed and priority
  aliases, and asynchronous OTP request APIs are not supported.
- **`binary`:** `compile_pattern/1`, `matches/2,3` and `replace/3,4` are
  missing.

## Wrong results and crashes still known

These are real differences from the BEAM that we have reproduced.

- Terms nested thousands of levels deep (an iolist built by prepending, for
  example) survive garbage collection, can be sent to other processes,
  captured in spawned funs, and stored in and read back from ETS and
  `persistent_term`. Comparing head-nested iolists with `<` or `>`, encoding
  them with `term_to_binary/1`, flattening them with `iolist_to_binary/1`
  and hashing them with `erlang:phash2/1` work at 200,000 levels, with
  BEAM-equivalent results. `==`, `=:=` and `iolist_size/1` also work at that
  depth. The ordering fix also applies to head-nested `ordered_set` keys.
  This is not a guarantee for every graph shape: sorting map keys still
  invokes nested comparisons, and deeply nested ETF decoding remains recursive.
- **External term format:** `binary_to_term/1,2` handles a subset of ETF tags;
  compressed terms, references and external funs are not decoded; PIDs and
  ports are decoded only for the local node and with creation zero. The
  `safe` option rejects atoms not already present in the native atom table.
- `erlang:phash2/1,2` use OTP's portable hash for data terms, replacing the
  earlier Nera-specific hash. Hashes previously stored by Nera may change.
  Native funs lack BEAM's module/index metadata, so their hashes are not
  BEAM-compatible. Process and reference identities are local to each runtime.
- `~p`, `~tp`, `~P` and `~tP` write printable Latin-1 lists as strings, and
  plain `~p` quotes printable Latin-1 binaries as `<<"b">>`. Unlike BEAM,
  `~tp` and `~P` still render those binaries numerically, and `~p` and `~P`
  do not wrap long terms. These limits apply to `io:format`, `io_lib:format`
  and `error_logger` message bodies.

## Reliability and performance

- TCP tests failed twice in one early full run for reasons that were never
  explained. They have passed since, but the cause is not proven.
- Differential echo fuzzing has run on Linux guests since December 23, 2026.
  The Gate 2 run on `2ed8c73` passed, including a 24-hour soak of both engines;
  earlier runs did not. Fuzz
  targets and property tests exist, but only the recorded runs count as fuzzing
  evidence.
- Benchmark figures are historical, from one Apple M4 Pro, and
  have not been revalidated.
- Binary size: a hello-world program links to a 47 MB executable.

## Tooling

- The formatter (`nera fmt`) was repaired for the reproduced guard-grouping
  defect. Full formatter equivalence with the compiler is not proven; review
  formatted code before committing it.
- Compiler warnings can differ from `erlc`. Report any false warning.

## Reporting a problem

When Nera gives a different result from the BEAM, the most useful report is a
single `.erl` file with the output of both. Open an issue in the project's
GitHub repository.

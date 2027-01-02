# Changelog

All notable milestones for the nera project are documented in this file.

## 0.1.2 — experimental maintenance candidate

The proposed `v0.1.2` tag drops the `-experimental` suffix from the download
names, not from Nera’s support status. The compiler and both editor packages
remain at version 0.1.2. The earlier `v0.1.2-experimental` prerelease is separate.

### Changes since `v0.1.2-experimental`

- `file:read_file/1`, `file:write_file/2` and `file:list_dir/1` return
  `{error, badarg}` for invalid filenames or non-iodata write data, as on
  OTP 29. This applies to direct calls, `apply/3` and external funs.
- `file` calls accept every filename OTP 29 accepts: atoms, also in
  `file:read_file/1`, `file:write_file/2` and `file:list_dir/1`, lists nesting
  code points and atoms, and on Unix binaries that are not UTF-8. A name
  holding a NUL is `{error, badarg}` in every call, `file:set_cwd/1` answers
  `{error, no_translation}` for a name that is not UTF-8, and
  `file:read_link/1` answers `{error, einval}` for such a target instead of
  a name with replacement characters.
- `nera check` and `nera build` now match OTP 29's errors for record field
  lists mixing `'_'` and `_`, and report `meaningless use of _ in update of
  record r` for `R#r{_ = Value}` instead of a syntax error.
- `illegal guard expression` for a record update in a guard, such as
  `when X#r{a = 1} =:= Y`, now points at the `#`, as in OTP 29, instead of the
  whole update. For `++`, `--`, `!` and a bare `M:F` it points at the operator.
- On Windows, `filename:pathtype/1` distinguishes volume-relative paths such
  as `/dir` and `c:dir` from absolute paths such as `c:/dir`. `filename:absname/1`
  supplies the current drive for paths such as `/dir` and normalizes Windows
  paths to forward slashes and lowercase drive letters. Unix behavior is unchanged.

- A call that reaches no function, through `apply/3`, `M:F(...)`, a remote
  fun or `spawn/3`, now raises `undef` with a stack trace that starts with
  the missing call, `{M, F, Args, []}`, as in OTP 29. The trace used to hold
  only the caller's frames, so a process spawned on a missing function
  exited with `{undef, []}` instead of `{undef, [{M, F, Args, []}]}`.
- `inet:getifaddrs/0` lists what OTP 29 lists on Linux, macOS and Windows:
  IPv6 addresses and their netmasks beside the IPv4 ones, broadcast and
  point-to-point peer addresses, and hardware addresses, in OTP's order. It
  used to list IPv4 addresses and netmasks only. On Linux and macOS an
  interface that is up is now also `running`, as OTP reports it. On Windows
  the addresses come from `GetAdaptersAddresses`, each with the netmask of
  the shortest prefix holding it, as in OTP.
- A process woken from `erlang:hibernate/3` now makes its call as
  `erlang:apply/3` does, so it reaches BIFs and native calls such as
  `file:write_file/2`. As on BEAM, a function the module does not export, or
  one that does not exist, now exits with `undef`. Before, the wake ran
  private functions, and any other function, BIFs and native calls included,
  printed a "function not found" line and exited with `badarg`.
- `erlang:hibernate/3` now raises `badarg` in the caller when its argument
  list is not a list or has an improper tail, such as `[a | b]`, as on
  OTP 29. It used to drop the tail, hibernate and wake with the elements
  before it, or with no arguments for a term that is not a list.
- On Linux and macOS, a connect to a listener's port after `gen_tcp:close/1`
  returns is now refused with `{error, econnrefused}`, as in OTP. The
  listener used to stay open until the runtime's socket thread closed it a
  moment later, so a connect in between was taken into its queue and then
  reset: it answered `{error, econnreset}`, or connected and then read the
  reset.
- Patterns accept a number under several signs or a sign before parentheses,
  such as `f(- -1)`, `f(-(2))` and `-(2) = X`, and match 1 and -2 as in
  OTP 29. They used to be syntax errors. Binary segments accept a minus before
  any value, as in `<<-(2):8/signed>>` and `<<-X:8>>`, where only a number
  could follow it.
- List-prefix patterns such as `[$a] ++ Rest` now compile and bind the
  remaining tail, as in OTP 29. Prefixes can be empty or contain integer and
  character literals, and can end in a string. Before, a bracketed prefix
  was rejected in a clause head and could never match in a match expression.
  In clause heads, `"ab" ++ Rest = Whole` now binds `Whole` to the whole
  argument rather than the tail, as in OTP; use parentheses to alias the tail.
- fast_xml's `fxml_gen_pt` now quotes Erlang character literals such as `$a`
  as `{char, Position, 97}` rather than `{integer, Position, 97}`, matching
  OTP 29. Outside quotation, characters still work as integers.
- `ets:give_away/3` raises `badarg` for the owner itself or a recipient that
  is not a live local process, as on OTP 29. A rejected transfer leaves the
  owner unchanged, so an exited recipient no longer leaves a named table
  reserved. `binary_to_term/1` refuses PIDs from a different node or node
  incarnation rather than mistaking them for local processes.
- Inside the `?AST` markers of fast_xml's `fxml_gen_pt` parse transform, a
  sign written before a number, as in `-1`, `+1` or `-1.5`, is now quoted as
  OTP 29 quotes it: a `prefix_expr` tree for the sign over the unsigned number
  at its own position. Before, the sign was folded into a single
  `{integer, Position, -1}` leaf. Outside quotation, signed numbers still
  compile as constants.
- Arithmetic patterns such as `fun(1 + 2) -> three end` inside fast_xml's
  `?AST` markers now quote the operator and its operands at their own
  positions, as in OTP 29. Outside quotation, these patterns still match
  the computed constant.
- Inside the `?AST` markers of fast_xml's `fxml_gen_pt` parse transform, code
  that comes from a macro's body, as in `?AST(?N)`, is now quoted at the
  position OTP 29 gives it: the macro's name where it is used. Before, the
  body of a macro defined in the same file was quoted at its `-define` line, a
  sign before a macro, as in `-?ONE`, was folded into the number, and some
  markers mixing written code and macros, such as
  `?AST(M#{key := ?VALUE})`, stayed an unquoted `ast__mark_/1` call.
- Inside the `?AST` markers of fast_xml's `fxml_gen_pt` parse transform, map
  patterns such as `#{name := N}` and string prefix patterns such as
  `"xmlns:" ++ Prefix` are now quoted as OTP 29 quotes them. Before, a marker
  holding one of these patterns stayed an unquoted `ast__mark_/1` call. An
  empty tuple `{}` or map `#{}` in a marker now keeps the plain form OTP gives
  it instead of becoming a syntax tree record.
- `spawn/3`, `spawn_link/3`, `spawn_monitor/3` and `spawn_opt/4` now start
  the functions `erlang:apply/3` reaches, such as `file:write_file/2` and
  `gen_tcp:accept/1`, where they raised `badarg` in the caller. As on BEAM, a
  function the module does not export now exits with `undef` in the new
  process instead of running, and so does one that does not exist, which
  raised `badarg` in the caller. `spawn(file, read_file, [Name])` runs the
  native `file:read_file/1` rather than the file module's private helper of
  the same name. `spawn_opt/4` now raises `badarg` for an argument list with
  an improper tail, as `spawn/3` does, instead of dropping the tail.
- A spawned fun or function whose last call waits on I/O, such as
  `file:write_file/2` or `gen_tcp:accept/1`, now exits normally after that
  call. When nothing earlier had suspended the process, Nera ran the function
  again each time the call finished, repeating the write or accept, and the
  process never exited. The initial process now stays alive after such a call
  while it has links, as it does when its function returns.
- `erlang:apply/3`, external funs and `erlang:function_exported/3` now reach
  `file:read_file/1`, `write_file/2`, `list_dir/1` and `get_cwd/0`. Code such
  as `lists:map(fun file:read_file/1, Paths)` now reads the files instead of
  raising `undef`.
- `nera check` and `nera build` accept a record construction that names every
  field and also has a `_ = Value` initializer, such as
  `#r{a = A, b = B, _ = '_'}` for a record with fields `a` and `b`, as OTP does.
  `Value` is not evaluated. The same wildcard in a pattern remains an error, as
  in OTP. Before, the construction failed with
  `'_' initializes no omitted fields`, which stopped ejabberd's match
  specification heads from compiling.
- `erlang:apply/3`, external funs and `erlang:function_exported/3` now reach
  `gen_tcp:listen/2`, `connect/3`, `accept/1`, `send/2`, `recv/2`, `unrecv/2`,
  `shutdown/2`, `close/1` and `inet:port/1`. Code such as
  `lists:foreach(fun gen_tcp:close/1, Sockets)` now closes the sockets instead
  of raising `undef`.
- The language server no longer aborts on a module holding a long list
  literal, such as a generated table of a few thousand entries. Checking the
  module, and the editor's semantic tokens, folding, highlight, definition,
  references and inlay hint requests on it, followed the list one element
  deeper at a time on the server's 2 MiB threads: checking overflowed the
  stack within 200 elements in a debug build and at 4,096 in a release build.
  Those steps now loop over the elements; a debug build checks a
  10,000-element list.
- Add process ports and additional OTP compatibility for ETS, behaviours,
  logging, persistent terms, code loading, expression scanning and in-process
  restart. These are partial implementations; see [known limits](docs/KNOWN_LIMITS.md).

- Checking and editing modules with long list patterns or binary operator
  chains no longer exhausts the language server's stack one element at a
  time. Releasing a parsed list and rewriting lists in PropEr type arguments
  also no longer recurse once per element.
- Long string-prefix patterns such as `"a" ++ "b" ++ ... ++ Rest` and long
  list literals in an `ets:fun2ms/1` fun no longer overflow the stack of the
  compiler or of the language server's 2 MiB threads. Parsing, checking,
  compiling and formatting them, `ms_transform` and the editor's requests
  followed them one element deeper at a time; they now loop over the
  elements. Inside the `?AST` markers of fast_xml's `fxml_gen_pt`, quoting
  an operator chain or a string-prefix pattern no longer recurses once per
  operator either. The transform walker, checks and lowering now walk the
  nested tuples without recursing, and `ms_transform` quotes operator chains
  the same way. Regression tests check and lower 2,048-operator chains and
  quoted string-prefix patterns on 2 MiB debug threads.
  operator either. The quoted syntax tree still nests one level per
  operator and compiling it follows that nesting, so on a 2 MiB thread a
  release build now compiles a quoted chain of about 640 operators, up from
  about 320.
- On Windows, a `gen_tcp:accept/1` that has to wait now parks on the same `mio`
  reactor as on Unix, which waits through a completion port instead of the
  `WSAPoll` readiness thread, whose cost grows with the square of the number of
  sockets it watches. Passive receives, sends, connects and active sockets stay
  on the readiness thread.
- On Windows, a `gen_tcp` receive waiting on a socket, or a send on it, whose
  peer has reset the connection answers `{error, closed}`, as OTP 29 does,
  instead of `{error, econnreset}`. A send that was parked when the reset
  arrived still answers `closed`, where OTP answers `ok`.
- On the Unix socket reactor, a `gen_tcp:send/2` started while an earlier send
  on the same socket is still waiting for its peer to read now waits behind it,
  so the peer gets each send whole and in the order they were called, as on
  Windows. Before, a send that found room could write its bytes ahead of the
  earlier send's rest, and a second send that had to wait took the first one's
  place, which then never returned. A send waiting behind another still ends at
  its `send_timeout`, when its process exits or when the socket is closed.
- `inet:setopts/2` now rejects malformed values before applying the list and
  raises `bad_generator` for a non-list or improper tail. The first occurrence
  of a repeated setting wins. IPv4 listeners and clients apply
  `tos` at creation, with the listener’s value inherited on accept.
  `inet:getopts/2` also reads routing, broadcast, TTL and keepalive tuning
  options where supported, and the stored TCP driver settings. After explicit
  close, `inet:port/1` returns `{error, einval}` and `gen_tcp:shutdown/2` returns
  `{error, closed}`.
- TCP sockets answer more like OTP. On a socket `exit_on_close` left
  unconnected, only the first `gen_tcp:send/2` returns `{error, closed}` and
  later ones `{error, enotconn}`; `inet:peername/1`, `gen_tcp:shutdown/2` and
  `gen_tcp:unrecv/2` return `{error, enotconn}`, `inet:port/1`
  `{error, ebadf}`, and `inet:getstat/1,2` the counts the socket had instead
  of `{error, einval}`. `inet:setopts/2` returns `{error, einval}` for an
  option OTP refuses on a TCP socket, such as an unknown name, before
  changing any, and sets `{tos, N}`. `inet:getopts/2` answers `buffer` 9216
  and leaves out `read_packets`. A `setopts` list of several active modes
  applies them last to first, so `[{active, once}, {active, true}]` is
  `once`, not `true`.
- After a passive receive closes a socket under `exit_on_close`, the socket
  stays unconnected, as OTP's driver keeps the port: a later receive returns
  `{error, enotconn}` instead of `{error, closed}`, and `inet:setopts/2` and
  `inet:getopts/2` work on its `active`, `packet`, `send_timeout` and
  `exit_on_close` options instead of returning `{error, einval}`. `getopts`
  leaves out the kernel options, `setopts` does not set them and refuses
  `tos`, and `inet:sockname/1` returns `{error, ebadf}`. An active mode tells
  the owner `{tcp_closed, Socket}` and, under `exit_on_close`, ends the socket;
  so do `gen_tcp:close/1` and the owner's exit.
- `gen_tcp` honours `{exit_on_close, Bool}`, as in OTP. With the default, true,
  a receive or active read that sees the peer's end closes the socket, so the
  peer reads the end of the stream and a later `send/2` returns
  `{error, closed}`; before, the option read `true` but the socket stayed open.
  `false`, from `listen/2`, `connect/3,4` or `inet:setopts/2`, keeps it open
  for writing, and accepted sockets inherit it. A send or raw receive on a
  closed socket now returns `{error, closed}`, as in OTP, not `{error, enoent}`.
- On Windows, `receive ... after` (and so `timer:sleep/1`), `erlang:send_after/3`
  and `erlang:start_timer/3` fire within about 2 ms of their time instead of on
  the next 15.625 ms clock tick. A 37 ms timeout used to resume about 10 ms late,
  and five 10 ms waits in a row took about 78 ms; they now take about 54 ms.
  The timer thread now waits on a high-resolution waitable timer (Windows 10 1803
  and later) and does not raise the program's timer resolution.
- Idle scheduler workers sleep until there is work for them instead of waking
  every 2 ms to look for it. On a 36-core Mac, a program waiting 2 s in one
  `receive ... after` made about 140 context switches instead of 29,600 and
  used no measurable processor time instead of 0.36 s; 2,000 back-to-back 1 ms
  timeouts made 6,100 instead of 35,800 and used 0.03 s instead of 0.17 s, and
  one busy process left the other workers asleep, in the same wall times. A
  worker still checks every 2 ms while more processes are runnable than the
  other workers can be running. A message that makes a process on another
  worker runnable wakes a sleeper when it queues the receiver on the shared
  injector, so the receiver can run even while the sender is in a long
  native call.
- A firing `receive ... after`, `erlang:send_after/3` or `erlang:start_timer/3`
  wakes one sleeping scheduler worker for each process it makes runnable,
  instead of every worker. On a 36-core Mac, 2,000 back-to-back 1 ms timeouts
  in one process used 0.26 s of processor time instead of 0.77 s and half the
  context switches, in the same wall time. Timeouts that fire together for
  several processes wake their workers together, so those processes still run
  in parallel.
- Socket calls that the Unix socket reactor finishes in the same pass, such
  as passive `gen_tcp:recv/2,3` calls, accepts, sends and connects, and their
  timeouts and closes, wake their scheduler workers as such timeouts do: a
  wake that the first woken worker passes on for work it left lands on a
  worker already waking instead of on a further sleeper. On a 36-core Mac, 16
  processes each receiving one byte from its own socket, 500 times over, took
  61 ms instead of 66 ms, with 1.44 context switches and 26 µs of processor
  time per receive instead of 1.76 and 33 µs. On Linux, under WSL2 with 16
  processors, the same receives took 1.31 context switches and 75 µs each
  instead of 1.72 and 87 µs, in the same wall time. Active-mode sockets and
  Windows sockets wake their workers as before.
- Wakes for sockets or timers that finish close together go to different
  workers: a batch skips the workers an earlier one has woken that are not up
  yet. Before, those were woken again, too few workers got up, and processes
  waited behind another's long native call. On a 36-core Mac, 16 processes
  each receiving from its own socket and then running a 0.7 ms `erlang:md5/1`
  call, 80 times over, took 72 ms instead of 77 ms, and receives that waited
  more than 0.3 ms fell from 1.1% to 0.1% in the median run.
- The thread that waits on sockets for `gen_udp` goes back to sleep once it
  has taken in a burst of waits, cancels and closes. Each one used to send it
  a wake signal, and it read at most 16 a turn, so a burst left a backlog that
  kept it running turns with nothing to do, each polling every waiting socket,
  until the backlog was read. A burst now leaves at most one signal.
- On native Windows, `file:get_cwd/0` and `os:find_executable/1` answer paths
  in OTP's form, with a lower-case drive letter and forward slashes
  (`c:/Users`), instead of `C:\Users`. Opening a directory with `file:open/2`
  returns `{error, eisdir}` instead of `{error, eacces}`, and
  `file:make_symlink/2` without the right to make links returns
  `{error, eperm}` instead of `{error, einval}`, as in OTP.
  `inet:getifaddrs/0` lists the IPv4 addresses of each interface, named and
  flagged as OTP does there, instead of returning `{error, enotsup}`.
- On native Windows, a passive `gen_tcp:accept/1` or `gen_tcp:recv/2,3` that
  has to wait parks on the readiness thread `gen_udp` uses instead of holding
  one of at most four blocking I/O workers, so a passive server no longer stops
  answering at its fourth idle client. The Windows smoke gate holds 1,000 idle
  connections.
- On native Windows, a `gen_tcp:send/2` whose peer is not reading, and a
  `gen_tcp:connect/3,4` still waiting for an answer, park on that readiness
  thread too instead of holding a blocking I/O worker, so four stalled sends or
  slow connects no longer stop a server from accepting and answering other
  clients. A send writes what the socket takes at once; the rest goes out after
  any send already waiting on the socket, and `send_timeout` and a local close
  end it as before. A connect to a name still looks the name up on a worker,
  which is free again once the connect has started.
- On Linux and macOS, a `gen_tcp:connect/3,4` still waiting for an answer
  waits with the socket reactor instead of holding one of the two blocking I/O
  workers, so two slow connects no longer hold up every other connect, name
  lookup and file operation. It still tries the next address when one fails
  and answers `{error, timeout}` at its deadline, and the connect code is now
  shared with Windows. A connect to a name still looks the name up on a
  worker first.
- On native Windows, active `gen_tcp` sockets (`{active, once}`, `true` or `N`)
  are read on that same readiness thread instead of one reader thread each, so
  a server's thread count no longer grows with its active connections. A
  Winsock connection timeout on an active socket now ends its reads with
  `{tcp_error, Socket, etimedout}` and `{tcp_closed, Socket}` instead of being
  taken for no data.
- An active socket whose read fails with an error other than a reset, such as
  a connection the system timed out, now tells its owner
  `{tcp_error, Socket, Reason}` and then `{tcp_closed, Socket}`, as in OTP, and
  under `exit_on_close` the socket closes. Before, no `tcp_closed` followed and
  the socket stayed open. All active read paths now report OTP's reason atom,
  such as `etimedout`, instead of error text. With `exit_on_close` off, the
  socket stops reading after a read error or the peer's FIN, but keeps its
  active option and write side. Setting an active mode again does not deliver
  another `tcp_closed`, even if a later passive close left it unconnected.
  On Windows, a line too long for an active socket still reports `emsgsize`
  and stays available for a passive receive.
- When the system times out a TCP connection, a passive `gen_tcp:recv/2,3`
  returns `{error, etimedout}` and closes the socket under `exit_on_close`.
  A receive's own deadline still returns `{error, timeout}` without closing.
- On native Windows, `gen_tcp:recv/2,3` on a closed socket, such as an active
  socket the peer's end closed under `exit_on_close`, returns
  `{error, closed}`, as on Unix and in OTP, instead of `{error, enoent}`.
- A connection accepted just as the process waiting in `gen_tcp:accept/1`
  exits is closed instead of being left open with no owner.
- Idle jemalloc arenas advance their normal decay without new allocations, using
  allocator background workers where available or the scheduler timer otherwise.
  This can reduce retained memory after connections close; Windows MSVC uses
  the system allocator and is unchanged.
- On the Unix socket reactor, a `gen_tcp:send` waiting for a peer that is not
  reading keeps its wait when another process receives or sends on the same
  socket, as on OTP; before, the newer call took the wait and the send never
  returned. A receive beside it, waiting before the send or after, gets the
  peer's bytes at once, and a newer send waits behind it; the sends that are
  waiting are served in the order they began to wait.
- `ssl:shutdown(Socket, write)` is a half-close, as in OTP: the socket keeps
  reading, so `setopts/2`, `recv/2,3` and active messages work until the peer
  closes, which arrives as `{ssl_closed, Socket}`. Cowboy's linger after a
  connection's last response now waits for TLS clients as it does for plain
  TCP ones. Nera still sends `close_notify` first; OTP does not.
- Each Nera process's 80 KB trace stack is allocated zeroed and, with jemalloc's
  `calloc_madvise_threshold` set to 64 KiB, stays unwritten until frames reach it:
  about 80 KiB less resident memory per idle connection on Linux. Windows MSVC's
  system allocator is unchanged.
- The `ssl` server supports listening, accepting and TLS handshakes, including
  client certificates and a scoped ClientHello pause. TLS remains unqualified
  for production; see the native TLS gate in `docs/PRODUCTION_ROADMAP.md`.
- Local-node `erpc:call/2,3` supports zero-arity funs, including separate
  monitored execution for finite timeouts. Distributed calls and the
  module/function/arguments arities are not implemented.
- The echo performance harness checks recorded results against the Gate 3
  service-fit budgets and reports each passing or failing limit.

- `nera check` and `nera build` take `-D NAME` and `-D NAME=VALUE` as `erlc` does
  (VALUE is an Erlang term), and `nera.toml` takes `defines` under `[project]`.
  `-include("x.hrl")` now looks in the including file's folder, then its own
  application's `include` folder, then the `-I` paths, so two applications that
  ship a header of the same name each get their own. Triple-quoted strings
  (EEP 64) parse with OTP's indentation rules.
- Nera compiles OTP 29 forms it used to reject: `record_info/2`, `is_record/2,3` in
  bodies and guards, EEP 58 map comprehensions and map generators, `-elif`, constant
  arithmetic such as `(1 bsl 4)` in patterns, U+00A0 as white space and
  `fun import/2` for a local function named `import`.
- New standard modules `sys`, `gen_event`, `gen_statem` and `alarm_handler`, and
  a fuller `proc_lib`, `gen_server` and `supervisor`: the sys protocol for
  hand-written special processes (`sys:handle_system_msg/6`), `proc_lib:hibernate/3`,
  `set_label/1`, `gen_server:stop/1,3`, `send_request/2,4` and `receive_response`,
  and supervisors with `one_for_all`, `rest_for_one`, map child specs,
  `restart_child/2`, `delete_child/2` and `count_children/1`. Their lifecycle
  traces are compared against BEAM in the tests.
- `gen_tcp:listen/2` takes `{port, P}` from its options over the port argument, as
  Ranch 2.5.0 expects, and `inet:setopts(S, [{active, N}])` delivers up to `N`
  messages, then `{tcp_passive, S}`, with OTP's counter rules, on the Unix
  reactor and Windows.
- `gen_tcp:send/2` honours `{send_timeout, Ms}`: a send that a peer which stopped
  reading holds for `Ms` milliseconds returns `{error, timeout}` on the Unix
  reactor and on Windows. Accepted sockets inherit the
  listener's value, `inet:getopts/2` reads it and `inet:setopts/2` changes it
  for the next send. The part of a timed-out send not yet written is dropped.
- Added the file, socket and resolver calls that 22 of 41 surveyed libraries
  use: raw `file` handles and path operations, `consult`, `filelib` queries and
  `fold_files`, `inet` addresses, options, counters and lookups, `gen_tcp`
  `connect/4`, `accept/2`, `shutdown/2` and `unrecv/2`, passive `gen_udp`,
  and `zlib:compress/1` and `gzip/1`. `inet_res:nnslookup/5` and `inet:getfd/1`
  answer `{error, enotsup}` and `file:script/1` does not evaluate: of the 92 listed
  calls 3 are deferred and the rest work, many with a documented limit. See `FEATURES.md` for each call's limits.
- `nera build` registers the specification of every application it compiles, so
  `application:ensure_all_started(cowboy)` needs no hand-written `load/1`; an
  application without a `mod` key starts as a library application, and `ssl`,
  `public_key` and `asn1` count as present until TLS lands. `ets:match/2`,
  `select/2`, `select_delete/2` and `match_delete/2` accept nested patterns and
  guards on every table type, which Ranch's `ranch_server:init/1` needs.
- Retired the blocking TCP fallback: Mio drives every Unix target, Windows uses
  Winsock, and a target that is neither stops the build with a message.
- New `crypto` calls on aws-lc-rs, which the libraries epgsql, mochiweb, jose,
  ejabberd, xmpp and p1_utils use: HMAC (`mac/4`, `macN/5`), `pbkdf2_hmac/5`,
  AES CBC, CTR, CFB128, ECB and GCM and ChaCha20-Poly1305 (`crypto_one_time/4,5`,
  `crypto_one_time_aead/6,7`, `crypto_init/4`, `crypto_update/2`), ECDH, ECDSA,
  Ed25519, X25519 and RSA (`generate_key/2,3`, `compute_key/4`, `sign/4,5`,
  `verify/5,6`), and `hash_equals/2`, `exor/2`, `bytes_to_integer/1`,
  `mod_pow/3`, `rand_uniform/2` and `supports/0`. Tests use published vectors
  where one exists (RFCs, NIST SP 800-38A, Wycheproof) and otherwise check
  round trips; the limits are in `docs/KNOWN_LIMITS.md`, among them RSA PSS
  needing an explicit salt length. `mac(poly1305, ...)` and raw ChaCha20,
  which jose's XChaCha20-Poly1305 path needs, are not available.
- The `ssl` client on rustls and aws-lc-rs, which eredis, epgsql, mysql-otp,
  emqtt, hackney and gun call: `connect/2,3,4` (also on a connected `gen_tcp`
  socket), `send/2`, `recv/2,3`, `setopts/2` and `getopts/2` with `{active, false |
  once | true | N}` and the `ssl`, `ssl_closed`, `ssl_error` and `ssl_passive`
  messages, `close/1`, `shutdown/2`, `controlling_process/2`, `peercert/1`,
  `negotiated_protocol/1` (ALPN), `connection_information/2`, `getstat/1,2`,
  `versions/0`, the cipher suite helpers and `format_error/1`. The TLS
  connection core is shared by every backend and by the server part that
  follows. The server calls (`listen`, `transport_accept`, `handshake`) are not
  provided; the differences from OTP are in `docs/KNOWN_LIMITS.md`.
- TCP backends share receive framing, retained bytes, write progress and socket
  lifecycle logic while keeping their platform-specific I/O. This is not feature parity
  ([#218](https://github.com/processone/nera/pull/218)).
- Runtime compile probes use separate scratch directories so parallel tests
  do not overwrite each other’s files ([#219](https://github.com/processone/nera/pull/219)).
- Closing a local TCP socket on the Mio backend completes parked exact receives
  and backpressured sends with `{error, closed}`, even when the peer stays open
  ([#220](https://github.com/processone/nera/pull/220)).
- A peer reset that a local close follows at once now reaches a parked receive
  or send as `{error, econnreset}` instead of `{error, closed}`, as on BEAM.
  This also holds when the close reaches the reactor before the reset's readiness
  event, so a service stopped just after a peer reset reports it.
- Local TCP test listeners bind only to loopback. `gen_tcp:listen/2` accepts
  an explicit IPv4 `{ip, Address}`; omitting it still binds all IPv4 interfaces
  ([#221](https://github.com/processone/nera/pull/221)).
- `gen_tcp:listen/2` applies `{backlog, N}` on every backend instead of always
  listening with a queue of 128, which a storm of connects could overflow.
  Omitting the option keeps 128.
- `logger` is available: `?LOG_*` macros from a bundled `kernel/include/logger.hrl`
  that `-include_lib("kernel/include/logger.hrl")` resolves without an OTP
  install, the logging API, process metadata, handler and filter management,
  level and module filtering, `logger_formatter` and a default handler that
  prints OTP's single-line format on stdout. `error_logger` now forwards into
  logger, so its output goes to stdout with a timestamp and level prefix
  instead of stderr. `?LINE` inside a macro body now reports the line of the
  invocation.
- RustRover’s File Problems view no longer lists Nera warnings twice. Warnings
  still update live and highlight their source ranges in the editor.
- `nera build` takes the compile date that `nera:compile_date/0` reports from
  `SOURCE_DATE_EPOCH` when it is set, so the build date no longer changes the
  objects it writes. A value that is not a whole number of seconds stops the
  build.
- ETS tables follow OTP's `private`, `protected` and `public` access rules. A
  process that does not own a table can no longer read a `private` one or
  change a `private` or `protected` one: the call raises `badarg` and the
  table is unchanged, as in OTP. Before, any process could read and write any
  table. `ets:info/1,2` now report the table's `protection`, which defaults to
  `protected`.
- ETS operations raise `badarg` on a missing or deleted table rather than
  returning an empty result or reporting success; `ets:info/1,2` still return
  `undefined`. `ets:give_away/3` raises `badarg` for non-owners. `ets:whereis/1`
  returns the current table’s integer identifier, not the name itself. The
  identifier cannot resolve to a replacement table registered under that name.
- A module with `-include_lib("stdlib/include/ms_transform.hrl")` compiles
  without an OTP install: Nera bundles the header, which declares the
  `ms_transform` parse transform that rewrites common `ets:fun2ms/1` calls.
  Before, only an installed OTP provided the header, and without one the
  module failed to compile.

### Also included in `v0.1.2-experimental`

- The first Windows x86-64 MSVC distribution is an unsigned ZIP with the
  compiler, matching runtime and Erlang standard library. Visual Studio x64
  C++ Build Tools and a Windows SDK are still required to link programs.
  See the [installation guide](docs/USAGE.md#release-archives) and
  [known limits](docs/KNOWN_LIMITS.md). macOS and Linux keep their four
  tarballs; the matching VS Code and JetBrains packages are separate downloads.
- The pinned Poolboy 1.5.2 worker lifecycle runs natively; this is not full
  Poolboy or Erlang/OTP compatibility.

- Process heaps and transferable message heaps keep one owner per shared binary
  backing. Garbage collection no longer scans duplicate owners of a backing,
  while binary allocation charges and collection thresholds stay unchanged.

- On the non-Windows standard-library TCP backend, closing a listener or
  socket wakes a pending accept or passive raw receive with `{error, closed}`.

- Compiled MFA spawns copy arguments to the child before scheduling it. This
  keeps monitored stacktraces intact when the caller's heap changes.

- Native JSON decoding builds wide objects with binary keys using a temporary
  index. Small objects and custom key types keep the existing fallback, and
  duplicate members still use the first value. Finalization does not yield,
  so large objects can still delay other processes on the same scheduler.

- Finite local `gen_server` calls use revocable reply aliases. Standard late
  replies no longer enter a caller’s mailbox after timeout cleanup; a reply
  already admitted before cleanup remains available to the final poll.

- Source builds on Windows x86-64 can link small Nera programs with the Visual
  Studio MSVC linker. CI runs the locked Rust workspace suite and a bounded
  native smoke, including passive TCP line-reader close.
- Local Windows x86-64 MSVC ZIP builds from Git Bash work without 7-Zip by
  using Windows PowerShell to create the archive.
- On Windows, closing a TCP socket completes a waiting passive line read with
  `{error, closed}`, even when the peer leaves its end open.
- On Windows, `nera deps get` links local path dependencies with directory
  junctions on NTFS. Developer Mode and administrator rights are not required.
- The formatter normalizes preprocessor directives after comments in CRLF files,
  just as it does in LF files.

## 0.1.1 — experimental maintenance candidate

- Compiler and formatter fixes improve Erlang syntax handling and preserve
  grouping and comment placement. The language server reports more diagnostics.
- Native runtime fixes cover process monitors, `gen_server` callback actions,
  binary operations and socket lifecycle behavior. Timed `gen_server` late
  replies still differ from Erlang/OTP.
- Cowlib and PropEr changes address specific library tests, not Cowboy
  compatibility. The passive TCP echo example is included but does not
  qualify the Linux pilot or promise restart latency.
- The build uses Rust 1.100.0 and adds build and runtime lookup fixes. The
  distribution includes the CLI and separate VS Code and JetBrains packages.

See the [installation guide](docs/USAGE.md#release-archives) and
[known limits](docs/KNOWN_LIMITS.md). The candidate targets macOS arm64 and
Linux x86-64 GNU for native qualification. Intel macOS and Linux arm64 GNU
archives are cross-builds without native verification; there is no Windows
archive. Nera remains experimental and is not ready for production.

Detailed 0.1.1 changes follow, up to the 0.1.0 history marker.

## Passive TCP echo example supports bounded local stop

- A separate socket owner lets the server close just the failed worker’s
  connection and releases stalled connections even if the server crashes.
  A local stop closes the listener, wakes idle reads, and gives admitted echo
  output up to 200 ms to drain. On Nera’s reactor path, socket close now wakes a
  pending raw zero-length receive with `{error, closed}`.
- The Linux loopback gate checks an exact echo after both orderly stop and a
  separate crash, using the same port.

## Passive TCP echo example releases reset connections

- Each connection worker takes ownership before reading and closes its socket
  when a receive or send ends the connection.

## PropEr properties resolve Erlang types in native builds

- Compile supported Erlang types and aliases into native module metadata so
  PropEr 1.5.0 can use them without scanning Erlang text or reading BEAM files.
- Cowlib 2.22.0 now passes all 32 original properties natively, including
  `cow_iolists:prop_split_test/0` with `iolist()`.

## Raw passive TCP reads report clean peer close

- On the reactor path, `gen_tcp:recv(Socket, 0)` returns `{error, closed}`
  after a clean peer FIN, whether EOF is already readable or wakes a waiting
  receive. TCP reset handling is unchanged.

## Native process monitors accept local registered names

- `monitor(process, Name)` and `monitor(process, {Name, node()})` watch the
  process registered under `Name`. Their `'DOWN'` messages report `{Name, node()}`
  and use the reason `noproc` if no process is registered when the monitor starts.

## Native `gen_server` casts succeed when the local name is unregistered

- `gen_server:cast/2` discards the cast and returns `ok` for an unregistered
  local name, as on BEAM. Nera's `{local, Name}` form behaves the same way.

## Self-monitoring and self-unlinking no longer block native processes

- `monitor(process, self())` returns a fresh reference without installing a
  monitor or sending a `'DOWN'` message, as on BEAM.
- `unlink(self())` returns `true` without changing the caller's links.

## Empty map updates reject non-map operands

- `X#{}` evaluates `X` once and returns the original map. If `X` is not a map,
  it raises `error:{badmap,X}`, as on BEAM.

## Native `gen_server` honors callback actions

- A callback can schedule an idle or custom-message timeout, hibernate, or
  run `handle_continue/2` before the server processes its next message.
- A malformed action fails startup or stops the running server with
  `{bad_return_value, Return}`. A running server calls `terminate/2` with its
  previous state and does not send the invalid return's reply. A custom timer
  whose deadline is outside the monotonic clock's range fails with `badarg`, as on OTP.

## 32-bit float segments round small integers as on BEAM

- `<<N:32/float>>` rounds integers in BEAM's small-integer range directly to
  binary32, so values just above or below a midpoint no longer round twice.

## `nera fmt` keeps comments between expressions in place

- A comment on its own line stays between the call arguments, binary operands,
  tuple elements, or map fields it was written between. It stays on its original
  side of a comma or operator, even if the next expression opens a container.

## Formatting keeps standalone comments before block keywords

- `nera fmt` keeps standalone comments before `end`, `after`, `catch` and
  `else` inside the same block, on their own lines before the keyword.

## `nera fmt` output reparses after negation of map or record expressions

- Map updates, record updates, and record field access bind before unary
  minus on a character literal, as on BEAM. For example, Nera reads
  `-$a#{k => A}` as `-($a#{k => A})`, including after `nera fmt` removes the
  parentheses.

## Erlang syntax compatibility for specs, generators, records and ranges

- `nera check` and `nera build` accept parenthesized `-spec(...)` attributes,
  spaced integer ranges in types, strict list generators (`<:-`), and record
  wildcard fields (`_ = Value` or `_ = Pattern`).
- A strict list generator raises `{badmatch, Element}` on a pattern mismatch
  rather than skipping the element. `nera fmt` keeps the strict operator and
  record wildcard syntax when formatting these forms.
- `nera check` and `nera build` reject record constructions in explicit guards
  when an omitted field has a default that is not a guard expression, as Erlang
  does. The error points to the record construction in the guard.

## Formatting keeps comments after unary signs

- `nera fmt` keeps a comment between a unary sign and its operand exactly
  once. A second format leaves the result unchanged.

## Inline runtime errors report the operation's source line

- Stacktraces for arithmetic and boolean operators, map updates, sends,
  matches, and binary construction now point to the failing operation or
  pattern, as on BEAM, rather than to an unrelated line. Macro-expanded
  operations follow BEAM's source locations, including multiline arguments.

## Tail calls to raising BIFs report their source line

- When a tail-position `apply/3` or `M:F(...)` calls `throw/1`, `error/1,2,3`,
  or `exit/1`, the captured stacktrace starts with the function that made
  the call and its call-site line, as on BEAM. Tail calls into compiled
  functions still omit the caller's frame.
- If a tail-position `apply/3` or `M:F(...)` reaches a native `erlang` BIF
  such as `hd/1` and the BIF rejects its arguments, the captured stacktrace
  starts with the BIF and the actual argument list, then the Erlang call site
  and line. Explicit raisers still do not add a BIF frame.
- If a tail `apply/3` or computed MFA call rejects a non-atom module or
  function, or an invalid argument list, the stacktrace starts with
  `erlang:apply` and the rejected operands before the Erlang call site and
  line. No target function is called.

## Message timers stop when their destination pid exits

- Native `erlang:send_after/3` and `erlang:start_timer/3` cancel pending
  pid-addressed timers when the destination exits. After the destination's
  `DOWN`, `erlang:cancel_timer/1` returns `false`, as on BEAM.
  Registered-name timers are unchanged.

## Native `gen_server` logs abnormal terminations

- The bundled `gen_server` logs OTP’s “Generic server terminating” report for
  abnormal stops, callback failures and failures in `terminate/2`. It includes
  the last message, state and reason. A call report includes the client's
  stack when it is available without waiting for the client. Ordinary
  `normal`, `shutdown` and `{shutdown, Term}` exits still do not emit this report.
- `format_status/1` can redact the message, state and reason in this report;
  legacy `format_status/2` can redact the state. If the modern hook fails,
  the report withholds those fields. This does not change the actual exit
  reason or redact separate process crash diagnostics.
- Crash reports bound term formatting work and output. Oversized fields
  appear as `<truncated>` without changing the server's exit reason.
- Standalone macOS executables ignore `SIGPIPE` at startup so a closed log
  pipe does not interrupt server exit. A closed stdout pipe can now return
  an I/O error instead of terminating the program by signal. The embedded
  runtime does not change its host's signal disposition.

## Native executables report abnormal entry-process exits

- An uncaught `exit(Reason)` in the entry process now reports `exit:Reason`
  on stderr and returns a non-zero status when `Reason` is not `normal`.
  `exit(normal)` and uncaught `exit/1` calls confined to child processes remain quiet.

## Term formatting names external funs

- `io:format("~p", ...)` now prints `fun lists:reverse/1` and
  `fun erlang:'+'/2` instead of `#Fun</1>` and `#Fun</2>`. Local fun
  rendering is unchanged.

## Small map literals register new atom keys in OTP order

- A literal such as `#{zeta => 1, alpha => 2, mid => 3}` lists `alpha`, `mid`,
  then `zeta` in `maps:keys/1`, `maps:to_list/1`, iterators and printed maps,
  as on OTP 29. Atoms already known to the runtime keep their order.

## List subtraction groups from the right, as on BEAM

- `++` and `--` share a right-associative precedence level. For example,
  `A -- B -- C` now means `A -- (B -- C)` instead of `(A -- B) -- C`, and
  `A -- B ++ C` means `A -- (B ++ C)`.
- `nera fmt` keeps the parentheses around a left-grouped pair of list
  operators, such as `(A ++ B) -- C`, and drops redundant parentheses on
  the right.

## Short-circuit chains group from the right, as on OTP

- Nera parses `A andalso B andalso C` as `A andalso (B andalso C)`, and
  does the same for `orelse`.
- `nera fmt` keeps the parentheses around left-grouped operands, such as
  `(A andalso B) andalso C`, so formatting leaves the parse tree unchanged.

## Other atom classes no longer catch exceptions

- A `try ... catch` clause with an atom class other than `throw`, `error`, or
  `exit` now matches no exception, as on BEAM. For example, `foo:X`, `'foo':X`,
  and `'_':X` all leave the exception for the next clause.

## `list_to_integer/1` rejects underscores in decimal text

- `list_to_integer("1_0")` now raises `badarg` instead of returning `10`, as
  on BEAM. Plain signed decimal text still converts to small integers and bignums.

## `nera check` lists unused-function warnings in declaration order

- Repeated checks of the same input show unused-function warnings in the same
  order within each module, without changing which warnings appear or where.

## Format argument warnings account for modifiers

- `nera build` and `nera check` no longer warn on valid literal `io:format` and
  `io_lib:format` calls using modifiers such as `~ts`, `~tp`, `~tw`, and `~lp`.
  The check counts the control character's arguments and any extra map-order
  argument supplied by `K`, so real count mismatches still warn.

## `process_info/1,2` returns `undefined` after `DOWN`

- Valid `erlang:process_info/1,2` queries for a local PID return `undefined`
  as soon as its monitor receives `DOWN`, even if runtime cleanup still
  holds the process table entry. Invalid items still raise `badarg`.

## `process_info/2` returns `[]` for an unnamed process

- `erlang:process_info(Pid, registered_name)` now returns `[]` rather than
  `{registered_name, []}` for a live unnamed process, as on BEAM. The list
  and all-info forms are unchanged.

## `nera check` lists exported-variable warnings in name order

- When one branching expression exports several variables that are used later,
  `nera check` lists their warnings by variable name. The warnings and their
  locations are unchanged, so the order no longer adds noise to diffs between runs.

## `nera fmt` keeps standalone comments between clause parameters

- A comment on its own line between parameters of a function or `fun`
  clause stays between those parameters instead of moving into the body.

## `nera lsp` checks every Cowlib module without crashing

- A module whose included header defines functions, such as Cowlib's
  `cow_hpack` and `cow_qpack`, no longer makes the editor check panic. The
  panic dropped the diagnostics of every module in the project.
- A function with thousands of clauses, such as the 4,096-clause
  `dec_huffman_lookup/2` that those modules include, no longer overflows the
  stack of the thread the server checks on, which aborted the server.
- All 25 Cowlib 2.22.0 modules now get their diagnostics, with and without
  `TEST` defined. Compiled code is unchanged.

## The language server checks files outside a project like `nera build`

- A module opened in the language server with no `nera.toml` and no `src/`
  folder now gets `?OTP_RELEASE` from the selected OTP installation, as
  `nera build` does. `-if(?OTP_RELEASE >= N)` blocks no longer report
  `undefined macro: OTP_RELEASE` and unmatched `-else` and `-endif` errors,
  when the file opens, is saved or is edited. Cowlib 2.22.0's
  `cow_http_struct_hd.erl` opened alone now shows its own warnings.
- The same files also resolve `-include_lib` headers from OTP applications,
  such as `stdlib/include/assert.hrl`, instead of reporting them unreadable.

## Undefined functions no longer look like unavailable modules

- `nera build`, `nera check`, and language-server project checks name the
  missing function in an available module, including its arity when known
  statically. For example, `lists:suffix/1` is not defined, even though
  `lists:suffix/2` is available. Calls to unavailable modules and private
  functions still get distinct diagnostics.
- `nera build`, `nera check`, and language-server project checks underline
  `spawn/3` when its module and function are known but the target cannot be
  resolved. Direct calls and name-only macro aliases point to the invocation,
  even for aliases defined in a header. The diagnostic does not guess the
  target's arity. Projects that defer undefined targets still do so.

## `lists:usort/2`, `merge/2,3`, `keymerge/3` and `ukeysort/2` build natively

- A module calling `lists:usort/2`, `lists:merge/2`, `lists:merge/3`,
  `lists:keymerge/3` or `lists:ukeysort/2` failed to build natively with
  "module `lists` is not available" or "not exported", although
  `FEATURES.md` listed `usort/2` as supported. The five functions now exist
  and return what OTP 29 returns: of equal elements, a merge takes the first
  list's first, and `usort/2` and `ukeysort/2` keep the first.
- Their argument errors follow OTP's: `function_clause` for an argument that
  is not a list, a non-fun or a bad key position, `{case_clause, L}` from
  `ukeysort/2` for a non-list `L`, and `badarg` for an improper tail left
  after the other list runs out. The `lists_merge_usort` fixture runs on Nera
  and BEAM.

## `error_logger` uses the native I/O formatter

- `info_msg/2`, `warning_msg/2` and `error_msg/2` now use the same directives
  as `io:format/2`. `~tp` and `~ts` render Unicode without shifting later
  arguments, and controls such as `~P` and dynamic field widths work in logs.
- Log levels and timestamps still go to stderr. Invalid formats log a
  diagnostic rather than raising or printing a partially formatted message.
- The bundled `gen_server` uses `~tp` to log messages received without a
  `handle_info/2` callback, so Unicode atoms in such messages are readable.

## `nera fmt` refuses a file it cannot parse

- `nera fmt`, `nera fmt --check` and `nera fmt --stdout` now print the
  compiler's syntax errors with their file, line and column, leave the file
  unchanged, and exit with status 1. Previously the formatter kept a form it
  could not parse as written and exited 0, so `--check` passed a file the
  compiler rejects. Other files given in the same run are still formatted.
  Syntax Nera does not support yet, such as map comprehensions, is reported
  the same way.
- A form that uses a macro is not checked: the formatter reads source before
  preprocessing, and such a form may parse only once its macros expand.
- An `.app` or `.app.src` file with anything after its term, such as a second
  term, is now a syntax error. `nera fmt` used to delete the rest of the file;
  the language server now reports the error in the editor.

## `lists:delete/2` builds natively

- `lists:delete/2` now removes the first exactly matching element, as on
  OTP 29. For example, `lists:delete(b, [a,b,c,b])` returns `[a,c,b]`.

## Record field access and update check the record

- `Expr#rec.fld` and `Expr#rec{...}` now raise `error:{badrecord, Value}`
  when `Value` is not a `rec` record, as on BEAM. A `rec` record is a tuple
  of the record's size whose first element is `rec`. Previously, Nera read
  or rewrote a field of another record or of a tuple of the wrong size, and
  raised `badarg` for a value that is not a tuple.
- In a guard, such an access fails the guard test, as on BEAM. The new
  values of an update are still computed before the check.
- The `record_badrecord` fixture checks this natively and on BEAM.

## Record updates evaluate their field values before the base

- Native record updates evaluate field values in the order written, then
  evaluate the base expression once, as on BEAM OTP 29. If a field value
  raises, the remaining values and base are not evaluated.

## `lists:prefix/2` builds natively

- Native builds can use `lists:prefix/2` to discover exported `prop_` functions.
  The function uses OTP's exact term equality and stops without walking the
  remaining list after a mismatch or a complete prefix.

## Formatter keeps a comment between guard tests on its line

- `nera fmt` now keeps a comment written after a `,` or `;` in a guard at the
  end of that test's line, and starts the next test on its own line, under
  the first test. Previously the comment moved into the next break, such as
  inside a later test's call, and a second format changed the layout again.
- A comment on its own line between guard tests, or right after `when`, also
  stays where it was written.

## Byte-only binary functions reject partial bytes

- `binary_to_integer/1`, `binary:at/2` and `binary:copy/1` now raise
  `badarg` for bitstrings with a partial last byte, as on OTP 29.
- `binary_to_integer(<<"1_0">>)` now raises `badarg` instead of returning
  `10`. Signed decimal integers without separators still parse normally.
- `binary_byte_arguments` checks these cases natively and on BEAM.

## `binary_to_float/1` follows OTP's float text rules

- Native `erlang:binary_to_float/1` uses the same parser as `list_to_float/1`.
  It accepts `<<"1,5">>` and stops at the first NUL byte, as on OTP 29.
- It raises `badarg` for text missing digits on either side of the radix,
  such as `<<".5">>`, `<<"5.">>`, and `<<"1.e5">>`, and for bitstrings with
  a partial byte. The `binary_to_float_text` fixture runs on Nera and BEAM.

## `demonitor/2` honors `flush` and `info`

- `[flush]` removes a queued `'DOWN'` notification for the given reference
  without disturbing other messages. `[info]` returns `false` if no active
  monitor was removed. The options can be combined, and invalid option
  lists raise `badarg`, as on BEAM.

## `lists:sort/1` and `lists:sort/2` keep equal elements in input order

- `lists:sort/1` and `lists:sort/2` are now stable, as on BEAM: elements
  that compare equal keep their input order. Sorting records by one field
  with `lists:sort(fun({A, _}, {B, _}) -> A =< B end, L)` returned
  `[{1,y},{1,z},{1,x},{2,a}]` for `[{2,a},{1,x},{1,y},{1,z}]` instead of
  `[{1,x},{1,y},{1,z},{2,a}]`, and `lists:sort([1.0,2,1,1.0,0,1])` swapped
  the equal `1` and `1.0`. Both sorts split the list by alternate elements;
  they now sort its first and second halves, as `lists:keysort/2` already
  did, and `keysort/2` shares the same code.
- `lists:usort/1` keeps only the first of the elements that compare equal,
  as on BEAM, so `lists:usort([1,1.0,1,2.0,2])` returns `[1,2.0]`. It
  removed only identical neighbours and returned `[1,1.0,2,2.0]`.
- `lists_sort_stable` checks this natively and on BEAM.

## `gen_server` runs cleanup before replying on stop and reports call timeouts

- When `handle_call/3` returns `{stop, Reason, Reply, State}`, the bundled
  `gen_server` runs `terminate/2` before sending `Reply`, as in OTP. The
  reply is still sent if `terminate/2` exits or raises.
- `gen_server:call(Server, Request, Timeout)` now exits on timeout with
  `{timeout, {gen_server, call, [Server, Request, Timeout]}}` and leaves no
  `'DOWN'` from the call monitor. If the server exits before replying,
  `call/3` reports the server's reason with the same argument list. The
  two-argument form omits `Timeout`. This does not change delivery of late
  replies.
- Calls to an unregistered local name now exit with
  `{noproc, {gen_server, call, Args}}`, as on BEAM, instead of raising `badarg`.
  `Args` contains the name and request, plus the timeout only for `call/3`.

## Large integer shifts match BEAM's limit

- A left shift past the 64-bit BEAM bignum limit now raises
  `error:system_limit`, whether called as `bsl` or `erlang:'bsl'/2`.
  Previously a huge count could raise `badarith` or make the process run
  out of memory.
- Shifting zero with a huge integer count returns zero. An arithmetic right
  shift that discards the entire magnitude returns zero or minus one,
  depending on the sign. Negative counts reverse the shift direction.

## Quoted exception classes in `try ... catch`

- `'throw':Reason`, `'error':Reason` and `'exit':Reason` now catch the same
  exceptions as their unquoted forms, as on BEAM. Previously, Nera parsed
  the quoted class as the reason pattern instead.

## Float conversion accepts the same options and rounds as OTP 29

- `float_to_binary/2` and `float_to_list/2` share option handling. The last
  format option wins, and malformed options or text over 255 bytes raise
  `badarg`. Oversized precisions such as `65536` no longer abort the process.
- Both conversions match OTP 29’s fixed-decimal rounding and `compact`
  behavior. For example, `0.15` at one decimal becomes `0.2`, while exact
  halfway values at 19 or more decimals round to even.

## Formatter keeps comments in patterns and after comprehension qualifiers

- `nera fmt` now keeps a comment written on its own line inside a list, tuple
  or map pattern, such as one between the elements of a function head's list
  argument, in that pattern. Previously the comment moved into the clause
  body.
- A comment after a list or binary comprehension's last qualifier, on its own
  line or on the qualifier's line, now stays before the closing bracket, which
  then starts its own line. Previously the comment moved after the form's
  final dot.

## Formatter keeps comments before a comprehension's `||`

- `nera fmt` keeps a comment between a list or binary comprehension's body
  and `||` on the body side, including a comment at the end of the body's
  line.

## Formatter keeps comments after a list's last element in the list

- `nera fmt` now keeps a comment written between a list's last element and
  its closing bracket inside the list, before the bracket. Previously the
  comment moved out of the list: after the form, or into the next argument
  of a call, such as inside a tuple that followed the list.
- A comment on the line of the last element, with the bracket on the next
  line, also stays inside the list, and a comment in an empty list stays in it.
- Tuples, maps, records and binaries keep a comment after their last element
  the same way.

## Formatter keeps comments on either side of a list tail's bar

- `nera fmt` keeps a comment on its own line between a list expression's last
  element and `|` before the bar. If the tail is itself a list, the formatter
  keeps the bar rather than flattening the two lists.
- A comment written after `|` stays between the bar and the tail, even when
  the tail is another list or `[]`.

## A `gen_server` without `handle_info/2` keeps running

- `handle_info/2` is optional, as in OTP. When a `gen_server` whose module
  does not export it gets a message that is not a call or a cast, it logs a
  warning, `** Undefined handle_info in Module` followed by
  `** Unhandled message: Msg`, and keeps running with the same state.
  Natively the server crashed with `undef`, so a later
  `gen_server:call/2,3` exited.
- An `undef` raised inside an exported `handle_info/2`, such as a call to a
  missing function, still stops the server through `terminate/2`, as in OTP.
- The new `gen_server_no_handle_info` fixture runs natively and on BEAM, and
  `gen_server_callback_crash` checks the `undef` case.

## `nera fmt` formats a `maybe` body that starts with a macro

- `nera fmt` now formats a function whose `maybe` body starts with a macro,
  such as `maybe ?M(1) end` or `maybe ?READY ?= Reply, ready end`, and keeps
  the macro as written. Previously, the formatter read `maybe` as an atom
  before the unexpanded `?`, failed to parse the function and left it
  unchanged. Building such code already worked and is unchanged.

## Types named in spec arguments and record fields count as used

- `nera check` and `nera build` no longer warn that a type is unused when a
  `-spec` or `-callback` names it only among its arguments, or a record field
  names it only in its type annotation, as erlc gives no warning. Previously
  Nera counted a type as used only in a spec's result or `when` constraints,
  or in another type definition, so `-type opts() :: map().` with
  `-spec init(opts()) -> ok.` warned `type 'opts/0' is unused`. Cowlib 2.22.0
  had 9 such warnings, in `cow_http2_machine`, `cow_http3_machine`, `cow_link`
  and `cow_uri_template`; it now has none, like erlc.

## Formatter keeps parentheses around comparisons, `#` bases and `!` targets

- `nera fmt` now keeps the parentheses around a comparison used as an operand
  of another comparison, as in `(A < B) =:= (C < D)`. Previously it printed
  `A < B =:= (C < D)`, which `erlc` rejects, because comparisons do not
  associate.
- The expression before a map update, record update or record access keeps
  its parentheses unless `erlc` accepts it bare, such as a variable, a literal
  or an update of the same kind. Previously the formatter printed
  `id(X)#{a => 1}` and `#{}#r{a = 1}`, which `erlc` rejects, and turned
  `(A + B)#{a => 1}` into `A + B#{a => 1}`, which updates `B` instead.
- A match, send or `catch` used as the target of `!` keeps its parentheses, so
  `(A = B) ! M` no longer becomes `A = B ! M`, which sends to `B` and matches
  `A` against the message.
- A macro written in parentheses as the target of `!`, such as
  `(?CATCH(X)) ! M`, keeps them, since it may expand to `catch` or a match.

## A catch reason repeating its class name is a comparison

- In `catch C:C -> a; _:_ -> b`, the reason `C` compares against the class
  `C`, as in erlc: the clause catches only `throw(throw)`, `error(error)` and
  `exit(exit)`. `nera check` no longer warns that `C` is unused or that the
  `_:_` clause, or an `error:_` clause, cannot be reached.

## `nera fmt` reads a character literal as one character

- `nera fmt` no longer reads the character in `$"`, `$'` or `$%` as the start
  of a string, quoted atom or comment, or the dot in `$.` as the end of a
  form. Previously, such a literal in one function moved the comment above the
  next function to the end of the earlier one, and formatting again added a
  second blank line below it. A `$.` followed by a space broke its line after
  the dot.
- Formatting `erlang/stdlib/json.erl` a second time now changes nothing.

## Field access and update on a record with a quoted name

- `R#'Rec'.fld` now builds and returns the field, and `R#'Rec'{fld = 2}`
  updates it, as on BEAM. Previously, Nera rejected both with "unexpected
  token" when the record name after a variable or expression was a quoted
  atom. Record creation `#'Rec'{}`, the index `#'Rec'.fld` and `#'Rec'{...}`
  patterns already built.
- The `record_quoted_name` fixture checks this natively and on BEAM.

## `nera fmt --stdout` prints files that are already formatted

- `nera fmt --stdout` now prints the whole formatted source of every file it
  is given. Previously it printed only files that formatting changed, so an
  already formatted file gave empty output, and an editor or script that
  replaced the file's text with that output emptied it.
- The `fmt_stdout` CLI test checks this with an already formatted module.

## Formatter keeps the parentheses in `-define` bodies

- `nera fmt` no longer drops parentheses from a macro body, so a macro gives
  the same value before and after formatting. Previously
  `-define(TWICE(X), ((X) * 2)).` became `-define(TWICE(X), X * 2).`, and
  `?TWICE(1 + 1)` then gave 3 instead of 4. Formatting `rand.erl` this way
  changed its compiled code.
- A `-define` that the formatter cannot lay out with the same tokens it was
  written with keeps the text it was written with.

## Macros defined with quoted names expand natively

- `-define('M', 1)` now defines `M` for both `?M` and `?'M'`.
  Function-like macros such as `-define('N'(X), X + 1)` also expand as on BEAM.

## `?MODULE` in a module with a quoted name is the module's atom

- In a module declared with a quoted name, such as `-module('qm').`,
  `?MODULE` now evaluates to the atom `qm`, as on BEAM. Natively the quotes
  became part of the atom, `'\'qm\''`, so `?MODULE:f()`, `fun ?MODULE:f/0`
  and `{local, ?MODULE}` named a module or process that did not exist, and
  escapes such as `\x41` were left undecoded. Names that need quotes, such
  as `'q-m'`, now read the same way.
- `preproc_quoted_module` checks this natively and on BEAM.

## `nera build` generates code on several cores

- `nera build` now generates each module's machine code in parallel, on up
  to 8 threads by default; `-j N` sets the count and `-j 1` restores the
  one-thread build. A Cowlib 2.22.0 build with the standard library, 46
  object files, drops from about 16 s to about 4.7 s at 8 threads. Peak
  memory rises from about 2.5 GiB to about 3.6 GiB.
- Object files are byte-identical for every `-j`. The floor is the single
  largest function, `cow_mimetypes:all_ext/1`, which takes about 3.6 s alone.
- `nera test` runs its per-test builds with `-j 1`, since it already builds
  one test per core.

## A `maybe` body can start with `catch`

- `maybe catch throw(Reason) end` now builds and returns `Reason`, as on
  BEAM. Previously, Nera read `maybe` as an atom and rejected `catch`.

## Big integers convert to the nearest float

- `float/1`, float arithmetic such as `N + 0.0` or `N / 1`, `math`
  functions and `/float` binary segments now round a big integer to the
  nearest float, ties to even, as BEAM does. Previously, when the top
  64-bit word of an integer was partly filled, set bits in its third word or
  below could be lost, so an integer just above halfway between two floats
  rounded toward zero: `float((1 bsl 200) + (1 bsl 147) + (1 bsl 60))` gave
  `1.6069380442589903e60` instead of `1.6069380442589906e60`.
- The `float_bigint_rounding` fixture checks these conversions, with
  `math:pow/2` for the `math` functions, natively and on BEAM.

## A crashing `gen_server` callback runs `terminate/2`

- When `handle_call/3`, `handle_cast/2` or `handle_info/2` raises an error or
  exits, the `gen_server` now runs `terminate/2` before it exits, as in OTP.
  `terminate/2` gets `{Reason, Stacktrace}` after an error and the exit reason
  after an exit, with the state from before the callback, and the server
  still exits with the callback's reason and stack trace. Natively
  `terminate/2` did not run, so cleanup there, such as closing sockets, files
  or ETS tables, was skipped.
- A callback that returns a value `gen_server` does not accept, such as `bad`,
  or a `{reply, ...}` from `handle_cast/2`, now stops the server through
  `terminate/2` with `{bad_return_value, Value}`, and a caller of
  `gen_server:call/2,3` exits with
  `{{bad_return_value, Value}, {gen_server, call, Args}}`. Natively the server
  ended with `{{case_clause, Value}, Stacktrace}` and skipped `terminate/2`.
  The server logs the stop as an error, with the first lines of OTP's
  "Generic server terminating" report: the last message, the state and the
  reason.
- As in OTP, an exception raised by `terminate/2` then becomes the server's
  exit reason.
- The new `gen_server_callback_crash` fixture runs natively and on BEAM.

## JSON decoding, file wildcards and directory listing

- `json:decode/1,3`, `filelib:wildcard/1`, `file:list_dir/1` and
  `filename:basename/1` are available natively. Cowlib's structured-header and
  URI-template tests build their cases with them, so EUnit cancelled both
  groups; they now run.
- `filelib:wildcard/1` supports `*` and `?`; other pattern syntax raises.
  JSON encoding is not provided.
- `math:log10/1` is available; the decimal library that Cowlib's
  structured-header tests use calls it.
- A file operation on a path that goes through a regular file now returns
  `{error, enotdir}` instead of `{error, einval}`.
- `filelib_wildcard` and `json_decode` check this natively and on BEAM.

## PropEr's parse transforms apply in native builds

- A module that names PropEr's `vararg` transform in
  `-compile({parse_transform, vararg})` now has each local
  `'MAKE_FUN'(Arity, Handler, Err)` call expanded as PropEr does: a fun of
  arity 0 to 20 that passes its arguments to `Handler` as a list, or `Err()`
  past arity 20. The original PropEr sources therefore build natively without
  BEAM preparation; before, `proper_gen` stopped on an undefined
  `'MAKE_FUN'/3`.
- A module that includes `proper.hrl` (which names `proper_transformer`) now
  exports its zero-arity `prop_` functions, and a local call in a `?FORALL`,
  `?LET` or `?LETSHRINK` type that names no function, import or auto-imported
  BIF becomes `proper_types:native_type/2`, as on BEAM. Before, such a call,
  like `iolist()` in Cowlib's `cow_iolists`, was an undefined function.
- This first step built all of Cowlib 2.22.0's properties from original
  sources. At the time, 31 of 32 passed natively; the last used `iolist()`
  and needed native type resolution.
- The formatter and editor highlighting still show the code as written; the
  language server's diagnostics see the transformed code, so it no longer
  reports `'MAKE_FUN'/3` as undefined.
- `parse_transform_vararg` checks the expansion natively.

## `binary:first/1` builds natively

- `binary:first/1` now returns the first byte of a binary, directly, through
  `fun binary:first/1` and through `apply/3`, and raises `badarg` for an empty
  binary, a bitstring or any other term, as on OTP 29. Natively a call failed
  to build with "unresolved function", and Cowlib's HTTP/2 state machine tests
  call it.
- `binary_first` checks this natively and on BEAM.

## `?FILE` expands to the source path

- `?FILE` now gives the source path as a string: `"ms.erl"` for
  `nera build ms.erl`, as with `erlc ms.erl`. Relative directory names are
  kept, and a source under the build's working directory is named relative
  to it. Previously the macro gave `"FIL"` or copied source text when its
  name was substituted by another macro.
- `preproc_file` checks this natively and on BEAM.

## `?MODULE_STRING` is the module name as a string

- `?MODULE_STRING` now evaluates to the module name as a string, as on BEAM:
  `"ms"` in module `ms`. Natively it was the macro's own text without its
  first and last characters, `"MODULE_STRIN"`, and through a macro that
  substitutes its name, such as `?INVOKE(MODULE_STRING)`, the source text
  around the call. Adjacent strings (`?MODULE_STRING ": "`), binaries
  (`<<?MODULE_STRING>>`) and patterns read it the same way.
- `preproc_predefined` checks this natively and on BEAM.

## Hexadecimal, control and unknown escapes decode as on BEAM

- Strings, quoted atoms, binaries and character literals now read every
  escape as OTP 29's scanner does. `"\x41bc"` and `"\x{41}bc"` are `"Abc"`,
  `'\x41bc'` is `'Abc'`, `'\^A'` is `'\001'`, `<<"\x00\x7f">>` is
  `<<0,127>>`, `$\d` is 127, `"\q"` drops the backslash and `$\x41` and
  `$\x{41}` build. Natively the backslash was kept, so `"\x41bc"` was
  `[92,120,52,49,98,99]`, a call such as `fun m:'\x41bc'/0` raised `undef`,
  and `$\x41` and `$\^A` did not build.
- An escape OTP rejects, such as `"\x4g"`, `'\x{110000}'` or `$\^1`, is now
  the compile error `illegal character` instead of literal text.
- `nera fmt` writes control characters in strings and quoted atoms as
  escapes (`\000`, `\d`, `\e`), as `io_lib:write_string/1` does, instead of
  raw bytes.
- `??Arg` in a macro writes delete as `\d` and a NUL character literal as
  `$\000`, as on BEAM, instead of `\177` and a raw NUL.
- The language server's folding and type lookup end a string or quoted atom
  after `\^\` at the next quote, as the compiler does.
- `escape_sequences` checks this natively and on BEAM, and `illegal_escape`
  checks the compile error.

## `~P` writes printable lists as strings

- `io:format/2` and `io_lib:format/2` with `~P` or `~tP` now write a
  printable list as a double-quoted string when BEAM does:
  `io:format("~P", ["hi\n", 5])` prints `"hi\n"` instead of `[104,105,10]`.
  The list qualifies as it does under `~p`. It is written whole whenever more
  than one level of depth remains, and as `[...]` at depth 1, so
  `["abc","def","ghi"]` at depth 3 prints `["abc",[...]|...]`. `~lP` and `~W`
  still write lists numerically.
- `io_format_depth_printable_list` checks this natively and on BEAM.

## `~p` writes printable lists as strings

- `io:format/2` and `io_lib:format/2` with `~p` or `~tp` now write a list as
  a double-quoted string when BEAM does: `"abc"` instead of `[97,98,99]`, and
  `"hi\n"` instead of `[104,105,10]`. A nonempty list qualifies when every
  element is a printable Latin-1 code (32 to 126 or 160 to 255) or `\n`,
  `\r`, `\t`, `\v`, `\b`, `\f` or `\e`, which print escaped, as do `"` and
  `\`. Lists inside tuples, maps and other lists are judged one by one. Any
  other element, such as 7, 127, 256 or an atom, keeps the list numeric, and
  `~lp` and `~w` still write lists numerically.
- `io_format_printable_list` checks this natively and on BEAM.

## `fun erlang:throw/1` builds natively

- A fun reference to `throw`, such as `fun erlang:throw/1` or
  `fun M:throw/1`, now builds natively, as erlc accepts it, and calling the
  fun throws its argument. Natively it failed to build with "unexpected
  token: expected atom, variable, integer, or '(', found 'throw'".
- `throw_fun_ref` checks the plain and quoted names, a computed module,
  `fun throw/1`, and calls through `apply/2` and `lists:map/2`, natively and
  on BEAM.

## Operators called as `erlang` functions

- The 29 operator functions that OTP 29's `erlang` module exports now work
  natively, as on BEAM: `erlang:'+'(1, 2)` returns 3, and
  `lists:foldl(fun erlang:'+'/2, 0, Xs)`, `apply(erlang, '+', [1, 2])` and a
  computed `M:F(1, 2)` behave the same way. This covers the arithmetic,
  bitwise, boolean, comparison, list (`'++'`, `'--'`) and send (`'!'`)
  operators. Natively, a direct call failed to build with "unresolved
  function `erlang:+/2`", and `apply/3` raised `undef`.
- Arithmetic, boolean and comparison operator functions are accepted in
  guards, such as `when erlang:'+'(X, 1) > 3`, and a guard where one raises
  fails, as erlc allows. `'++'`, `'--'` and `'!'` stay illegal in guards.
- A fun reference to a quoted function name, such as `fun erlang:'+'/2` or
  `fun lists:'reverse'/1`, now names the function without its quotes.
  Natively it failed to build, and `nera fmt` rewrote it to
  `fun lists:'\'reverse\''/1`.
- Editor completion after `erlang:` offers the operator functions and
  inserts their names quoted, such as `'div'`, so the call parses.
- `erlang_operator_functions` checks every operator function natively and on
  BEAM.

## `list_to_float/1` is available natively

- A module that calls `erlang:list_to_float/1` now builds natively instead
  of failing with "unresolved function `erlang:list_to_float/1`".
- It reads the same text as BEAM: `list_to_float("1.5")` returns `1.5`,
  `"1,5"` also returns `1.5`, and the text ends at a NUL. Other text, such
  as `"1"`, `".5"` or `"1_0.0"`, a value beyond the float range such as
  `"1.0e309"`, digits beyond it before a `,` radix, and an argument that is
  not a list of bytes raise `badarg`. A value below the float range, such as
  `"1.0e-400"`, returns a zero of its sign.
- `list_to_float_text` checks this natively and on BEAM through direct,
  `apply` and fun reference calls.

## Active TCP lines keep their start across a mode change

- When an active `{packet, line}` socket on the reactor path (macOS, Linux
  and the BSDs) has read part of a line, those bytes now start the next
  line, as on BEAM. This holds when the socket is set
  `{active, false}` and then re-armed with `{active, once}`, or read with
  `gen_tcp:recv(Socket, 0)`. Natively the line arrived without its start,
  for example `<<"def\n">>` instead of `<<"abcdef\n">>`, and the missing
  bytes could start a later line instead.
- After `{packet, raw}`, a passive receive returns those bytes first.
- The `tcp_line_partial` fixture checks this natively and on BEAM.

## `catch Expr` as a call argument or tuple element

- A bare `catch Expr` now compiles as the first argument of a call and as
  the first element of a tuple, as `erlc` accepts: `id(catch error(badarg))`,
  `F(catch throw(x))` and `{catch exit(e), 1}`. Natively these failed with
  "expected ')', found 'catch'" or "expected '}', found 'catch'" and needed
  extra parentheses, such as `id((catch X))`.
- `nera fmt` removes those parentheses, so code it formatted now compiles.
- A catch in a later argument or element, and list elements such as
  `[catch error(x)]`, already compiled.
- `catch_argument_element` checks call arguments, list and tuple elements
  natively and on BEAM.

## A value thrown by a `gen_server` callback is its return value

- When `handle_call/3`, `handle_cast/2` or `handle_info/2` throws a value,
  such as `throw({reply, Reply, State})` or `throw({noreply, State})`, the
  `gen_server` now handles it as if the callback had returned it, as in OTP:
  the caller gets its reply, and the server keeps running with the new state
  or stops through `terminate/2`. Natively the throw ended the server with
  `{{nocatch, Value}, Stacktrace}`, so the caller got that exit and later
  calls got `noproc`.
- A value thrown by `terminate/2` is ignored like a returned one, so the
  server exits with its stop reason instead of `{{nocatch, Value}, Stacktrace}`.
- `gen_server:call/2,3` now drops the `'DOWN'` message of a server that stops
  right after it replies, as OTP does. Natively the caller kept it in its
  mailbox.
- An error or exit in a callback still ends the server, as before.
- The new `gen_server_thrown_return` fixture runs natively and on BEAM.

## `float_to_binary/1,2` exponents match BEAM

- `float_to_binary/1` and `float_to_binary/2` with `[]` or `{scientific, N}`
  write exponent signs and at least two digits, such as `e+15`, `e+00` and
  `e-03`, instead of `e15`, `e0` and `e-3`.
- `float_to_binary_text` checks the same output natively and on BEAM.

## Built-in atom keys of small maps iterate in BEAM's order

- A map of up to 32 keys now lists its built-in atom keys as BEAM does:
  `maps:keys(#{true => 1, false => 2})` returns `[false, true]` and
  `maps:keys(#{ok => 1, error => 2})` returns `[error, ok]`. Natively `true`
  and `ok` came first.
- This holds for `maps:keys/1`, `values/1`, `to_list/1`, `fold/3`, `map/2`,
  `filter/2`, `foreach/2`, iterators, `io:format` and `io_lib:format` with
  `~w` and `~p`, and `term_to_binary/1`.
- It covers the 32 atoms that are built into Nera's runtime and that BEAM has
  before it loads a program. They keep the order Erlang/OTP 29 gives them
  among themselves, which begins `false`, `true`, `infinity`, `normal`,
  `error`, `undefined`.
- Other atom keys are unchanged and can still differ from BEAM: the 12 other
  built-in atoms come next, then the program's atoms in the order of Nera's
  atom table. BEAM places some of its own atoms, such as `timeout`, between
  the built-in ones; natively they come after all of them.
- The `map_builtin_atom_order` fixture checks this natively and on BEAM.

## Failed conditional matches in `maybe` without `else`

- A failed `?=` in a native `maybe` block without `else` now returns the
  unmatched value instead of raising `else_clause`, as on BEAM.

## Passive TCP receives return one line at a time

- On a passive `{packet, line}` socket, `gen_tcp:recv(Socket, 0)` and its
  timeout form return one complete line, including `\n` or `\r\n`, even when
  several lines are waiting. An unfinished line survives a timeout and is
  discarded if the peer closes before completing it. Lines above 300,000
  bytes, including the terminator, return `{error, emsgsize}`.

## Bare binary comprehension bodies match `erlc`

- Bare calls, signed expressions, map literals, record literals and record
  indexes are syntax errors as binary comprehension bodies. For example, write
  `<< (id(X)) || X <- L >>` instead of `<< id(X) || X <- L >>`.
- `nera fmt` leaves rejected bodies as written and keeps required parentheses
  on valid bodies.

## Native `erlang:send/2,3`

- Direct and dynamic `erlang:send/2,3` calls now send to a pid, a registered
  name, or `{Name, Node}`, using the same delivery path as ordinary `!` sends.
- `send/2` returns the message; `send/3` returns `ok` for local sends and drops
  remote sends on a non-distributed node, returning `noconnect` when requested.
  It accepts `nosuspend` and `priority` without changing local message order.
  Invalid options raise `badarg` before delivery.

## Included-header diagnostic locations

- `nera build`, `nera check` and the language server report lexer and
  preprocessor errors in the header that contains them, with that header's
  line and column. This also applies to nested `-include` and `-include_lib`
  directives.

## Generated MIME tables compile with less memory

- The compiler reuses backend variable slots for block-local temporaries in
  functions without suspension points. Parameters, values shared between
  blocks and values read before a local definition keep distinct slots.
- Cowlib 2.22.0's unchanged `cow_mimetypes` module now compiles and links on
  Linux x86-64 under a 6,800,000 KiB address-space limit instead of aborting
  on allocation. Its 1,009 literal MIME lookups and eight path/fallback checks
  pass on both Nera and Erlang/OTP 27.3.4.6.

## Throw stack frames name the throw's line

- The top frame of a `throw/1` stacktrace now names the line of the throw
  call, as `error/1`'s frame does and as on BEAM. Previously it named line 0
  or a line left by an earlier call, sometimes one in another function. This
  shows in caught stacktraces, in the `{{nocatch, Value}, Stacktrace}` exit
  reason and in the native crash report.
- The `throw_stacktrace_line` fixture checks caught, catch-clause, multi-line,
  fun, comprehension and uncaught throws natively and on BEAM.

## Native sends preserve negative integers

- Native sends no longer turn negative small integers into large positive
  integers. This affected tuples built in the send expression, such as
  `self() ! {id(-3)}`, and messages copied between processes.
- Retained ETS snapshots now count toward full garbage collection, so a process
  that reads frequently replaced table entries can reclaim old data sooner.

## Process startup deadlines

- `proc_lib:start_link/5` now kills an unacknowledged child when its finite
  timeout expires and returns `{error, timeout}`, including to callers that
  do not trap exits. Zero polls immediately; `infinity` remains unbounded.
- Timeout cleanup waits for child termination and removes only that child's
  startup monitor and exit signals, preserving unrelated mailbox messages.

## Active TCP line sockets discard incomplete lines at close

- On the TCP reactor path, peer close on an active `{packet, line}` socket
  sends `{tcp_closed, Socket}` without delivering an unterminated last line,
  as BEAM does. Complete lines delivered before close keep their terminators.

## TCP receive deadlines

- `gen_tcp:recv/3` now returns `{error, timeout}` when its finite timeout
  expires, for both available-data and exact-length reads. Previously an idle
  connection could wait forever. A timeout leaves the connection open and
  preserves bytes already read for the next receive.
- A zero timeout polls without waiting; `infinity` and `gen_tcp:recv/2` still
  wait without a deadline.

## Formatter keeps named fun names unquoted

- `nera fmt` now prints a named fun's variable name as written, so
  `fun Loop(0) -> ...` stays valid Erlang. Previously it printed
  `fun 'Loop'(0) -> ...`, which `erlc` rejects with a syntax error.

## Binary comprehension bodies written as segments are rejected

- A binary comprehension body with a size, a type or several segments, such as
  `<< X:16 || X <- L >>` or `<< X, Y || X <- L >>`, is now a compile error, as
  in `erlc`. Previously Nera compiled it and ignored the size and type.
- A bare remote call such as `<< erlang:error(boom) || _ <- L >>` is also an
  error. Previously Nera read `erlang` as the value and the call as its size,
  so the call never ran. Write `<< (erlang:error(boom)) || _ <- L >>`.
- `nera fmt` leaves these bodies as written instead of deleting the size, the
  type or the call.

## Formatter keeps trailing comments on their lines

- `nera fmt` now keeps a trailing comment on the line of the code it follows,
  so formatting a formatted file changes nothing. Previously a comment could
  move to a later clause on each run, and some comments were deleted, such as
  all but the first comment on the elements of a list.
- A list, tuple, map, record or binary that holds comments keeps the line
  breaks it was written with, because the comments describe those lines.
- An attribute with a comment between its tokens, such as a `-record` with a
  comment on each field, keeps the lines it was written on.

## Formatter keeps binary comprehension body parentheses

- `nera fmt` now keeps the parentheses around a binary comprehension body such
  as `<< (id(1)) || _ <- L >>` or `<< (erlang:error(boom)) || _ <- L >>`.
  Previously it removed them. `erlc` rejects the result, and Nera read the
  remote call as a segment `erlang` with a size, so a second format deleted
  the call.
- The formatter keeps the parentheses on valid bodies that OTP requires to be
  parenthesized, such as calls, operator expressions, maps, records and signed
  numbers. Binaries and variables stay bare, and other bodies keep the form
  they were written in.

## Non-boolean comprehension filters raise bad_filter

- A list or binary comprehension filter that is not a guard test and returns
  neither `true` nor `false` now raises `error:{bad_filter, Value}` as on
  BEAM. `[X || X <- [1], self() ! later]` raises `{bad_filter, later}`.
  Previously Nera skipped the element, so a filter that returned the wrong
  value by mistake silently dropped elements instead of crashing.
- This holds for list and binary generators, for filters on inner and outer
  generators, for filters before the first generator and for a filter after
  other true filters. Elements before the bad one are still produced; later
  filters, bodies and elements do not run.
- A filter that is a guard test, such as `X` or `X + 1`, keeps guard rules:
  any value but `true` skips the element, as on BEAM.
- The `lc_bad_filter` fixture runs these comprehensions natively and on BEAM.

## Out-of-range floats raise badarg or fail to compile

- `float/1` now raises `error:badarg` for an integer that rounds beyond the
  float range, as on BEAM. Previously `float(1 bsl 1100)` returned an
  infinite float, which prints as `inf`; a guard such as `float(X) > 0.0`
  passed, and `float(X) + 1.0` raised `badarith` instead of `badarg`.
  Integers up to the largest float still convert.
- `binary_to_term/1` now raises `error:badarg` for an encoded float whose bits
  are infinity or NaN, alone or inside another term, as on BEAM. Previously it
  returned `inf`, `-inf` or `NaN`.
- A float literal beyond the float range, such as `1.0e309`, is now a compile
  error with OTP's `illegal float` message, also in an unused macro
  definition. Previously it compiled to an infinite float. As with `erlc`, a
  literal in a section that `-ifdef` or `-if` skips is ignored, and literals
  that round to the largest float or underflow to zero still compile.
- The `float_conversion_badarg` fixture runs the conversions natively and on
  BEAM; `float_literal_out_of_range` checks the compile error.

## apply rejects an argument list that is not a proper list

- `apply(Module, Function, Args)` and `apply(Fun, Args)` now raise
  `error:badarg` when `Args` is not a list or ends in an improper tail, as on
  BEAM, and the function is not called. Previously Nera stopped at the first
  tail that was not a list and called the function with the elements before
  it: `apply(erlang, length, [[1, 2] | z])` returned 2, and
  `apply(erlang, node, not_a_list)` called `node()`.
- This holds for built-in and compiled functions, unknown functions, computed
  module and function names, tail calls, `erlang:apply/3` applied to itself,
  remote funs including `fun erlang:apply/3`, terms that are not funs and
  processes spawned to run apply. `apply_improper_args` runs these cases
  natively and on BEAM.

## Active line-mode sockets keep the line terminator

- A socket in `{packet, line}` mode with `{active, once}` or `{active, true}`
  now delivers each line with its terminator, `"\r\n"` or `"\n"`, as on BEAM.
  `"P\r\nQ\n"` arrives as `<<"P\r\n">>` and then `<<"Q\n">>`. Previously Nera
  removed the terminator and delivered `<<"P">>`, so code written for BEAM that
  matches on the terminator never matched, and an empty line arrived as `<<>>`.
- This holds whether the line is already waiting when the socket is armed or
  arrives later, for lines that arrive in pieces, including a split between
  `"\r"` and `"\n"`, and for the line reader used where the reactor is
  unavailable.
- Code that relied on Nera removing the terminator must now remove it itself,
  as on BEAM.
- `tcp_line_terminator` runs these cases natively and on BEAM. The
  `tcp_active_once`, `tcp_reactor`, `tcp_reactor_perf` and
  `tcp_reactor_stress` fixtures now expect the terminator.

## Stacktraces keep eight frames

- A captured stacktrace now keeps at most its 8 innermost frames, BEAM's
  default `backtrace_depth`. Previously Nera kept every active call, up to
  10,000 frames. This applies to `try ... catch Class:Reason:Stack`,
  `catch Expr`, `{Reason, Stack}` and `{{nocatch, Value}, Stack}` exit
  reasons, the uncaught crash report and
  `process_info(self(), current_stacktrace)`, so each shows the same frames,
  as on BEAM.
- `erlang:raise/3` keeps the first 8 frames of a longer stacktrace, as on
  BEAM. Shorter stacktraces are kept whole.
- `erlang:system_flag(backtrace_depth, Depth)` is not supported; the depth
  is always 8.
- The `stacktrace_depth` fixture checks each exception class, `catch`,
  `raise/3`, an error's exit reason and the current stacktrace natively and
  on BEAM; `scripts/test-stacktrace-order.py` checks the native crash report.

## export_all modules called from other modules

- A module compiled with `-compile(export_all)` no longer gets
  `function '...' is unused` warnings, as with erlc: every function is
  exported, so other modules may call any of them.
- `apply_export_visibility` now also checks static calls, a static tail call,
  static remote funs and `spawn/3` into functions that only `export_all`
  exports, with or without an `-export` list, natively and on BEAM.

## Send to {Name, Node} on the local node

- `{Name, Node} ! Msg` with `Node` the local node now delivers `Msg` to the
  process registered as `Name`, as on BEAM, instead of raising `badarg`. When
  no process is registered under `Name`, the message is dropped without an
  error and the send still evaluates to `Msg`, inside and outside `try`.
- Nera is never distributed, so a send to `{Name, Node}` with another node
  is dropped, as on a BEAM node that is not alive.
- Other destinations are unchanged. A bare name nobody registered raises
  `badarg`, as on BEAM. Any destination that is not a pid, an atom or a tuple
  of two atoms also raises `badarg`; BEAM accepts a reference there as a
  process alias, which Nera does not support.
- `send_name_node` runs unchanged natively and on BEAM.

## List generators reject sources that are not proper lists

- A list generator whose source is not a list, or whose list ends in an
  improper tail, now raises `error:{bad_generator, Term}` as on BEAM, with
  `Term` the source or the tail it reaches. `[Y || Y <- id(a)]`,
  `[Y || Y <- id([1 | a])]` and `<< Y || Y <- id([<<1>> | a]) >>` raise
  `{bad_generator, a}`. Previously they raised `badarg`.
- This holds for list and binary comprehensions and for inner generators.
  Elements before an improper tail are still produced, filtered and
  generated from first.
- Programs that run on BEAM are unaffected.
- The `lc_bad_generator` fixture runs these comprehensions natively and on
  BEAM.

## Uncaught throws exit with nocatch

- A process started directly with the native spawn BIFs that dies from an
  uncaught `throw(Value)` now exits with `{{nocatch, Value}, Stacktrace}`, as
  on BEAM. Monitors receive it in `'DOWN'` messages, and linked processes
  receive the same reason, including a process trapping exits in an `'EXIT'`
  message. Previously they received only `Value`, which could not be told
  apart from an `exit/1` reason.
- A thrown `normal` or `kill` is no longer taken for that exit reason. A
  linked process that does not trap exits used to carry on after a thrown
  `normal` and die as `killed` after a thrown `kill`; it now dies with the
  same wrapped reason, as on BEAM.
- The stacktrace is the captured one, including a trace supplied by
  `erlang:raise/3`. A throw caught by `catch` or `try` still ends the process
  normally. The crash report printed for the process is unchanged.
- Processes started through the bundled `proc_lib` spawn wrappers are not
  covered: those wrappers catch the throw and exit with the bare value.
- The `uncaught_throw_exit` fixture checks monitor and link delivery,
  propagation through a non-trapping link, rethrown, unmatched and
  `try ... after` throws, saved and empty traces, and caught throws, natively
  and on BEAM.

## andalso and orelse check their left side

- `andalso` and `orelse` whose left side is not `true` or `false` now raise
  `error:{badarg, Left}` before the right side runs, as on BEAM, instead of
  returning a value. Inside `try` the handler gets it and no later code runs;
  outside `try` the process stops there.
- The right side's value is still returned unchecked. A guard with a
  non-boolean left side fails without raising; one that compares such an
  `andalso`, as in `when (X andalso true) =:= 5`, used to pass and now fails.
- A map pattern key that raises, such as `#{(K andalso true) := V}` or
  `#{(K + 1) := V}` with a wrong `K`, now makes the pattern not match, as on
  BEAM, instead of raising or matching another key.
- `andalso` and `orelse` now test their left side for `true` without a
  runtime call.
- `andalso_orelse_badarg` runs unchanged natively and on BEAM.

## Invalid raise arguments return badarg

- `erlang:raise/3` now returns the atom `badarg` without raising when the
  class is not `error`, `exit` or `throw`, or the stacktrace is not a proper
  list, matching BEAM. A rejected call in an `after` body no longer replaces
  the original exception.
- `raise_badarg` runs unchanged natively and on BEAM, covering direct, tail,
  apply, computed and fun calls, continuation after rejection, cleanup and
  valid exception classes. Stack frame-format validation remains separate.

## External calls respect module exports

- `apply(Module, Function, Args)` and variable module/function calls now raise
  `error:undef` when the target function exists but is not exported, as on BEAM.
  Tail calls, external fun calls and qualified self calls respect the same exports.
- Exported functions, including those exported by `-compile(export_all)`, remain
  callable. Local private calls, local funs and their metadata keep private access.
- `apply_export_visibility` runs the same assertions natively and on BEAM,
  including zero- and multi-argument callbacks and exports with another arity.

## Stable tuple-key sorting

- `lists:keysort/2` now compiles natively and sorts tuples in ascending order
  by their Nth element. Equal keys retain their original order, including
  integer and float keys that compare equal, as on BEAM.
- The Erlang stdlib implementation uses contiguous merge-sort halves and
  keeps all tuples; it does not sort by the other tuple fields.
- `lists_keysort` runs unchanged natively and on BEAM, covering key positions,
  equal and mixed-type keys, long inputs, exhaustive short lists, argument
  errors and direct, apply, dynamic and fun-reference calls.

## Float text matches BEAM

- `~w` and `~p` use the same shortest round-tripping float text as
  `float_to_binary/2` with `[short]`, including scientific notation for
  `9007199254740992.0` and `1.0e16`.
- `float_to_list/1` keeps twenty decimal places and writes exponent signs
  and at least two digits, such as `e+15`, `e+00` and `e-03`.
- `float_to_list/2` now compiles and runs through direct, apply and fun calls.
  It supports `short`, `compact`, `{decimals, N}` and `{scientific, N}`,
  with BEAM's rounding, option ordering and conversion size limits.
- `float_text` checks the same output and error assertions natively and on BEAM.

## Failing binary pattern sizes reject the pattern

- An exception while evaluating a binary pattern's size now makes the
  pattern fail instead of escaping as `badarith` or `badarg`, matching BEAM.
  Later clauses remain available, and a surrounding `try` does not catch
  the size error. A failed `=` match still raises its ordinary `badmatch`.
- `binary_pattern_size_failure` runs unchanged natively and on BEAM,
  covering arithmetic and BIF sizes, valid extraction, clause fallthrough,
  function heads, funs, receives, exception handlers, `maybe` and generators.

## Binary split options match BEAM

- `binary:split/3` now supports `trim` to remove trailing empty parts and
  `{scope, {Start, Length}}` to limit matching, including negative lengths.
  Bytes outside the scope remain in the returned parts; matches must fit
  wholly inside the scope. `trim_all` still removes every empty part.
- Unknown options, malformed or out-of-range scopes, and partial-byte
  subjects now raise `badarg` instead of being ignored or rounded to bytes.
  `binary:split/2` rejects partial-byte subjects too.
- `binary_split_options` runs the same assertions natively and on BEAM,
  including empty inputs, scope boundaries, duplicate options, sub-binaries
  and direct, apply and fun-reference calls.

## MFA spawn runs erlang BIFs in the child

- `spawn/3`, `spawn_link/3` and `spawn_monitor/3` now dispatch erlang BIFs
  inside the new process instead of rejecting them in the caller.
- Valid `list_to_binary/1` and `list_to_bitstring/1` calls exit normally;
  invalid inputs produce the BIF's own error reason in the child, including
  the `{badarg, Stacktrace}` received through monitors and trapped links.
- BIF arguments belong to the child's heap. Compiled entries retain their
  existing lookup path, and malformed outer argument lists raise caller `badarg`.
- Literal auto-imported `spawn_link/3` calls retain the linking BIF rather
  than lowering to the unlinked spawn instruction. Qualified and computed
  `spawn/3` calls use the actual runtime symbol; dynamic calls also dispatch it.
- The shared dynamic dispatcher also includes the remaining registered erlang
  BIF signatures, including `raise/3`, so spawned BIFs do not become `undef`.
- All closure-spawn helpers run external funs through the ordinary fun dispatcher.
  `spawn_link/1` and `spawn_monitor/1` reject nonzero-arity funs with caller `badarg`;
  `spawn/1` and `spawn_opt/2` safely report child `badarity`, matching BEAM.
- `spawn_bif` runs natively and on BEAM, covering all three spawn forms,
  child-local state, suspension, nested apply, argument lifetime and the
  previously omitted BIF signatures, including explicit `raise/3` exit reasons.

## Dynamic bitstring BIFs match direct calls

- `bit_size/1` and `is_bitstring/1` now work through `apply/2,3`, variable
  module/function names and fun references instead of raising `undef`.
- Dynamic `bit_size/1` returns the bit count and raises `badarg` for
  non-bitstrings; dynamic `is_bitstring/1` returns `true` or `false`, as on BEAM.
- `bif_bitstring_dynamic` runs unchanged natively and on BEAM, covering empty,
  partial-byte, large and extracted bitstrings, non-bitstrings and higher-order
  fun consumers with explicit completion.

## Bound catch classes are captured by funs

- A fun that uses an already-bound name only as a catch class now captures
  its value. A mismatching exception falls through instead of treating the
  name as a fresh class variable.
- The same read counts as a use of the outer binding, removing false
  unused-variable warnings.
- `fun_catch_class` checks matching and mismatching classes, nested and named
  funs, comprehension helpers and fun-head shadowing natively and on BEAM.

## Branch exports count later reads as uses

- Names bound in `case`, `if` and `receive` branches no longer get false
  unused-variable warnings when code reads them after the construct, including
  nested branches, clause patterns, receive timeouts and later fun captures.
- The unused-variable pass checks direct matches consistently in branch bodies
  and keeps warnings for genuinely unread or fun-local bindings. A later fun
  that shadows a name does not count as reading the exported value.
- Later reads inside comprehensions and `maybe`, including conditional-pattern
  comparisons, and key/size reads in match patterns reach the bindings they
  consume without leaking across local scopes.
- Warning regressions cover the existing `nested_case_exports` fixture and
  `branch_export_warnings`, shared by native and BEAM execution.

## Regression coverage for case exports inside maybe bodies

- A diagnostic regression protects names bound in every `case` branch and read
  later in the same `maybe` body from false unbound-variable errors.
- `maybe_case_exports` checks both branch results in plain bodies and before or
  after conditional matches, including match failures and explicit completion,
  using the same fixture natively and on BEAM. The existing compiler behavior
  is unchanged.

## Record field defaults reject outer variables

- `nera check` and `nera build` reject variables in record field defaults with
  `variable 'X' in record definition`, including bindings such as
  `begin X = 1, X end` and bare variable defaults.
- Unused records and explicitly overridden defaults are checked too. Suppressing
  warnings does not suppress these errors. Fun-local variables and comprehension
  generator bindings remain valid.
- Warning-analysis and CLI regressions cover the diagnostic and both commands.

## Pattern inputs are checked before their own bindings

- Function heads, `case`, `receive`, `try ... of`, catch and `maybe ... else`
  clauses now reject map keys and binary sizes supplied only by the same
  pattern, including sibling arguments and nested patterns, as `erlc` does.
- Ordinary `=` and conditional `?=` matches apply the same check. Keys and
  sizes bound before the match, including by its completed right-hand side,
  remain available; earlier segments of the same binary still supply sizes.
- Compiler-error fixtures cover each pattern site; `pattern_clause_inputs`
  checks valid prior inputs and sequential binary sizes natively and on BEAM.

## Comprehension guard filters fail instead of raising

- List and binary comprehension filters that are guard expressions now skip
  an element when evaluation raises, as on BEAM. For example, `map_size(X) > 0`
  skips non-maps instead of raising `badmap`.
- The same rule applies to leading filters and filter-only comprehensions.
  Ordinary filter expressions, generator sources and bodies keep their errors;
  local overrides and imports use the module's call resolution policy.
- `comprehension_guard_filter` runs unchanged natively and on BEAM, covering
  mixed maps, arithmetic, nested generators, compound guards, record defaults,
  evaluation order, captures and ordinary exceptions.

## Comprehension filters retain bindings across generators

- Names bound in a list or binary comprehension filter remain available to
  later generator sources, map keys, binary sizes, filters and templates.
- Generated helpers pass the bound values forward without repeating filters;
  later generator shadowing still preserves the values needed to resume outer
  iterations.
- Only definitely bound filter values cross helper boundaries; skipped
  short-circuit operands do not supply values. Diagnostics recognize earlier
  filter bindings in conditional rematches and shadowing.
- `comprehension_filter_bindings` runs unchanged natively and on BEAM, including
  mixed generators, closures, deferred bitstring tails, short-circuit filters,
  conditional rematches and evaluation traces.

## Short-circuit bindings report their unsafe operator

- `nera check` and `nera build` report `variable 'Y' unsafe in 'andalso'`
  (or `orelse`) when later code reads a name bound only in the right operand,
  matching `erlc` rather than reporting only an unbound-variable error.
- Prebound names, bindings from the left operand and names used only within
  the right operand remain valid. Fun and comprehension bindings stay local.
- Enclosing match patterns and later `maybe` items or comprehension filters
  cannot reuse conditional names as fresh bindings. The same checks apply in
  expression callees, receive timeouts and record-default expressions.
- Formatting preserves parentheses around match, send and catch operands of
  binary operators, including flattened chains, so these programs retain their
  syntax and grouping after formatting.
- Analyzer, formatter and compile-error regressions cover both short-circuit
  operators.

## Unsupported float segment widths compile as on OTP 29

- Literal float segment widths outside the supported encodings no longer reject
  the entire module, including widths scaled by a unit. They emit OTP's
  `bad float bit size` warning instead of a compile error.
- Construction retains runtime `badarg` failures, while impossible patterns
  fall through or raise `badmatch` in a body match. Valid 16-, 32- and 64-bit
  encodings remain unchanged.
- `binary_float_unsupported_width` runs unchanged natively and on OTP 29,
  covering evaluation order, guards, handlers, heads, funs, receive and
  list/binary comprehensions.

## Catch expressions preserve error stacktraces

- `catch Expr` now returns `{'EXIT', {Reason, Stacktrace}}` for errors with
  the captured stacktrace from `try ... catch Class:Reason:Stacktrace`,
  instead of always returning an empty list.
- Re-raising with `erlang:raise/3` preserves the supplied trace, including
  an explicitly empty one. Normal values, throws and exits are unchanged.
- The `catch_error_stacktrace` regression runs unchanged natively and on BEAM,
  checking shared raising/caller frames and metadata, resumed errors, nested
  catches and real full, shortened and empty re-raised traces.

## Membership rejects invalid list tails

- `lists:member/2` now raises `badarg` for a non-list argument or an improper
  tail reached before a match, as on OTP 29. A match before the invalid tail
  still returns `true`; proper-list results and exact equality are unchanged.
- The `lists_member_badarg` regression runs unchanged natively and on BEAM,
  covering direct, apply, computed and remote-fun calls, varied invalid tails
  and long lists.

## Nested case bindings remain safe outer inputs

- A variable bound on every path through nested cases remains available after
  the outer case, including as a map key, binary size or fun capture.
- Mixing a nested case with a directly binding branch no longer produces a
  false unsafe-variable error. Later partial matches compare against the
  already-bound variable instead of treating it as a new binding.
- Exported-variable warnings now recognize nested case exports and do not
  report later matches of the same bound name as fresh exports.
- Bindings inside `catch` or the right operand of `andalso`/`orelse` do not
  become safe outer inputs; reading them afterward is now a compile error.
- `nested_case_exports` runs unchanged natively and on BEAM; diagnostic
  regressions retain rejection of missing inner/outer paths and fun-local names.

## Comprehensions keep filters before the first generator

- List and binary comprehensions evaluate leading filters once, in order,
  before evaluating a generator source. A false filter skips later filters,
  sources and the body, as on BEAM.
- Filter-only comprehensions produce the body once when the filters pass,
  or an empty list or bitstring when they do not.
- The `comprehension_leading_filter` regression runs unchanged natively and
  on BEAM, checking results, evaluation order, captures and exceptions.

## Fatal self-exit signals stop execution immediately

- `exit(self(), Reason)` now stops before the next expression when the signal
  is fatal: `kill` even while trapping exits, or any reason while not trapping.
  Catch handlers and `after` bodies do not run for an exit signal, as on BEAM.
- A self-sent `normal` signal terminates a process that is not trapping exits;
  `normal` from another process is still ignored. Trapped non-`kill` signals
  remain messages, and `kill` still becomes the monitor reason `killed`.
- Normal self-signals capture their suicide-request status when sent. A normal
  self-signal sent while trapping does not become fatal if trapping is disabled
  before the pending signal is handled.
- Pending signals retain their provenance separately from message contents.
  Ordinary or already-trapped `{'EXIT', Pid, Reason}` messages cannot become
  fatal signals when a later exit signal arrives.
- The `exit_self` regression runs unchanged natively and on BEAM, covering
  direct and dynamic calls, tail calls, handlers and receive resumption.

## Closures compare by code and captured values

- Closures created from the same fun expression with equal captured values
  compare equal under `==` and `=:=`, as on BEAM, even after copying or garbage
  collection. Different fun expressions and different captures remain distinct.
- Equal closures can be used interchangeably as process dictionary, map and ETS
  keys. Captured integers and floats retain numeric equality under `==` but
  exact identity under `=:=` and in exact-key stores.
- The `fun_equality` regression runs unchanged natively and on BEAM, including
  compound and nested captures and all four ETS table types.

## Formatter preserves negated negative literals

- Formatting `-(-0)` and negated negative big integers retains the grouping
  needed to keep the two minus signs separate. Previously these expressions
  could become an invalid `--` token.
- The formatted Erlang parses successfully and remains unchanged on a second
  formatting pass, including base-prefixed and underscore-separated literals.

## Bitstring segment unit diagnostics match BEAM

- `/bitstring` and `/bits` reject every explicit unit other than 1 in
  construction and patterns. Valid-range conflicts retain BEAM's unit message
  and declaration order.
- Zero and out-of-range units now report `bit type {unit,N} undefined`, as on
  BEAM, including integer literals too large for a machine word. The parser
  still rejects invalid units before converting them to its stored unit type.
- Direct compile-error regressions cover `/bitstring-unit:8`, a zero `/bits`
  unit and an out-of-range `/bitstring` pattern unit.

## ETS tables survive owner exit through their configured heir

- `ets:new/2` honours `{heir, Pid, GiftData}`: a live heir inherits the
  table and its contents before the old owner's `EXIT` or `DOWN` signals,
  and receives `{'ETS-TRANSFER', Table, OldOwner, GiftData}`.
- Gift data owns its storage across the creator's garbage collection and
  exit. `ets:info/1,2` includes the configured heir, or `none`.
- Tables without an heir, with a dead heir, or with the exiting owner itself
  as heir are deleted. Explicit table deletion does not notify the heir.
- The legacy `{heir, Pid}` option transfers without a notification;
  `{heir, none}` disables inheritance. Later heir options take precedence.
- `ets_heir` checks named and unnamed tables of all four types, four exit
  paths, gift lifetime, manual ownership transfer and concurrent heir exit,
  unchanged natively and on BEAM. Changing heirs with `ets:setopts/2`
  remains unsupported.

## Process exits release ETS tables before exit signals

- A dead process's ETS tables without a live heir are deleted before linked
  processes receive `EXIT` or monitoring processes receive `DOWN`, as on BEAM. This also covers
  processes killed by a linked process's exit.
- A child restarted by its supervisor can immediately create the same named
  table without racing the previous owner's cleanup.
- The `ets_freed_before_signal` regression checks five exit paths and repeated
  supervised restarts, unchanged natively and on BEAM.

## Stored bitstrings keep their bytes and exact bit length

- ETS and `persistent_term` now own copies of non-byte-aligned bitstrings,
  just as they already do for whole-byte binaries. Small inline values and
  large reference-counted values remain equal after the storing process exits
  or collects garbage, as on BEAM.
- Copying reads preserve the final partial byte's logical bit length and remain
  valid after the table is deleted or the persistent term is erased.
- Bitstring keys and bag duplicate checks compare significant bits and exact
  length, not descriptor addresses or unused trailing bits, so copies remain
  interchangeable as keys, including inside lists and tuples.
- The `ets_stored_bitstring` and `ets_bitstring_keys` regressions exercise
  writer lifetimes, copying reads, boxed updates and copied-key operations
  unchanged natively and on BEAM.

## Receives nested in after bodies resume at their own wait

- A `receive` directly inside another receive's `after` body now waits for
  its own timeout and receives messages sent while it waits, as on BEAM.
- Values evaluated earlier in the `after` body survive suspension. Previously
  the enclosing receive could resume inside the inner receive before those
  values or the inner timeout had been initialized.
- The `receive_nested_after` regression runs unchanged natively and on BEAM,
  covering message and timeout wakes, tail position, deeper nesting and
  successive inner receives.

## Initial process handles signals queued during its final slice

- When the initial entry function returns with links still held, the scheduler
  now checks its inbox after publishing the wait. A message or exit signal sent
  while the process was still running no longer remains stranded and hangs
  program termination.
- EXIT fragments carry their signal classification in the same inbox push.
  A worker that wakes itself before the sender's wake attempt now handles a
  fatal exit as an exit, rather than completing normally.
- Runtime regressions exercise both deliveries through the worker loop,
  including a sender paused after its push, and both inbox drain paths. An
  empty-inbox control retains the initial process's wait and links.

## Deep term operations use heap-allocated work stacks

- `<` and `>` comparisons, `term_to_binary/1`, `iolist_to_binary/1` and
  `erlang:phash2/1` handle iolists nested 200,000 levels deep in head
  position without overflowing the native stack. A shared native/BEAM
  regression checks ordering, complete encoded bytes and flattened output.
- `erlang:phash2/1,2` now use OTP's portable data-term hashing instead of
  Nera's FNV-style hash, including byte-list packing, binary blocks and
  order-independent map pairs. Previously stored Nera hash values may change;
  fun hashes still lack BEAM's function metadata.

## Oversized binary copies raise Erlang errors

- `binary:copy/2` checks result-size multiplication and the binary header's
  bit-length limit before reserving storage. Impossible sizes and refused
  reservations raise `system_limit` instead of panicking across the native
  boundary and aborting the program.
- Counts accept unsigned machine-word integers, including boxed integers;
  invalid counts and non-binary inputs raise `badarg`, as on OTP, even when
  the result would otherwise be empty.
- Copies charge reductions for output bytes and yield between bounded chunks.
  A small input repeated many times no longer monopolizes a scheduler. The
  completed output reuses its allocation rather than copying it again.
- Allocation and garbage collection remain synchronous. A successful virtual
  memory reservation does not guarantee sufficient physical memory; this
  change does not contain operating-system out-of-memory termination.

## Native test executables use fresh private storage

- `nera test` no longer compiles into a predictable PID-based directory that
  another local user could pre-create. Every test gets exclusively created,
  randomized temporary storage, retained through execution and cleaned on all
  normal result paths. EUnit uses the same storage policy.
- On Unix, test directories are created with mode 0700 even under a permissive
  umask. Nera checks temporary-root ancestry against rename attacks, falls back
  to a protected home directory when needed, and fails before compilation if
  neither location is safe. Existing paths are never repaired or removed.
- Relative test fixtures still resolve from the project working directory.

## proc_lib start_link reports crashes before acknowledgement

- `proc_lib:start_link/3,5` now monitors the child from its creation. If the
  child dies before `init_ack`, a caller trapping exits receives
  `{error, Reason}` instead of waiting forever; a non-trapping linked caller
  exits with that reason, as on BEAM.
- Error reasons keep their stacktrace, and uncaught throws use
  `{{nocatch, Value}, Stacktrace}`. Startup consumes its own exit/monitor
  messages without removing unrelated messages or the link after a successful
  acknowledgement.
- The `proc_lib_init_crash` fixture checks both arities, error/exit/throw,
  normal termination before acknowledgement and both `init_ack` forms
  natively and on BEAM. Finite timeouts and spawn options remain unsupported.

## Stacktraces list the raising function first

- Captured exception stacktraces now list the raising function before its
  callers, as on BEAM. Previously they listed the outermost caller first,
  so `hd(Stack)` in `try ... catch Class:Reason:Stack` identified the wrong
  function. This also corrects captured traces carried in `{Reason, Stack}`
  exit reasons, such as a failed `gen_server` start.
- `erlang:raise/3` keeps the supplied stacktrace's order, including when it
  re-raises a captured exception.
- Uncaught crash reports keep the raising function first, with a corrected
  "most recent call first" header. `process_info(self(), current_stacktrace)`
  now lists the innermost function first too.
- The `stacktrace_order` fixture checks caught errors, throws, exits and
  failed matches, re-raises, the current stacktrace and stack-bearing exit
  reasons on native Nera and BEAM.

## Exited processes are no longer reported alive after shutdown

- `is_process_alive/1` now returns `false` once a process publishes its exit,
  even if its worker has not yet removed the process table entry. Previously
  a supervisor could finish stopping its children and exit, yet an observer
  receiving its `DOWN` could briefly see a stopped child as still alive.
- A deterministic runtime regression holds that ordering between exit-signal
  delivery and table removal. The existing `supervisor_shutdown` fixture
  continues to check that all children are stopped before shutdown completes.

## Linked exits release a woken process's runnable slot once

- When a linked process exits and kills a process that was woken but has not
  run yet, the scheduler now releases that process's runnable slot once.
  Previously the slot stayed counted, so a program whose remaining processes
  were all blocked could hang instead of ending.
- A killed queue entry is discarded before handling pending exit signals,
  preventing a second cleanup and runnable-count decrement.
- A runtime regression replays receive and I/O wakes before the linked exit,
  including a pending kill signal, and checks blocked-only termination through
  the worker's idle path. Ready, running and unwoken waits are controls.

## Unary plus compiles and checks its operand

- Unary plus expressions such as `+X` and `+id(1)` now compile natively.
  As on BEAM, a number is returned unchanged, including big integers and
  the sign of floating-point zero; a non-number raises `error:badarith`.
- In a guard, an invalid operand fails the guard. In a `try` body, the
  error reaches the handler before later expressions run.
- Formatting preserves unary plus and its operand grouping.
- The `unary_plus` fixture checks these behaviors natively and on BEAM.

## Exported-variable warnings respect fun and generator shadowing

- Nera no longer reports `variable 'K' exported from 'case'` when a later
  fun head or comprehension generator binds a fresh `K`, matching
  `erlc +warn_export_vars`. This also applies after `if`, `receive` and `try`,
  in named funs and in list and binary comprehensions.
- A later read that still reaches the branch-bound variable keeps its
  exported-variable warning, including captures, guards, generator sources,
  map keys and binary sizes.

## Funs stored in ETS and persistent_term keep their captured values

- A fun inserted into an ETS table or stored with `persistent_term:put/2`
  now carries its own copy of its captured values, as on BEAM. Previously
  the stored fun pointed into the heap of the process that stored it, so
  once that process exited or collected garbage, calling the fun read freed
  memory: it could return a wrong result, raise `badfun` or crash.
- This holds for a fun nested in a list, tuple or map in the row, and after
  `ets:update_element/3` copies the row again.
- A fun read with `ets:tab2list/1` or `persistent_term:get/1` is now a copy
  in the reading process, so it keeps working after the table or the
  persistent term is deleted.
- The `ets_stored_fun` fixture checks these cases natively and on BEAM.

## Messages between two processes arrive in the order they were sent

- A message one process sends another is now always received after the
  messages that process sent it earlier, as on BEAM. Previously a later
  message could be received first: when it was sent while the receiver was
  between two runs, it went straight into the receiver's mailbox, ahead of
  an earlier message that was still waiting to be moved there. The
  `receive_nil_message` fixture failed this way now and then, receiving
  `[[], [], e]` instead of `[[], e, []]`.
- Programs that run on BEAM are unaffected.
- The `send_order_between_processes` fixture streams numbered messages
  between several pairs of processes and checks their order, natively and
  on BEAM.

## Sending and storing deeply nested terms

- A term nested hundreds of thousands of levels deep, such as an iolist
  built by prepending (`[Acc, Chunk]`) or a chain of tuples or maps, can now
  be sent to another process, captured in a spawned fun, stored in ETS and
  read back with `ets:lookup/2` or `ets:tab2list/1`, as on BEAM. Previously
  the program died with a bus error: in ETS from about 5,000 levels, when
  sent or captured from about 14,000.
- Such a term also works as the key of a `set` table, and with
  `persistent_term:put/2` and `persistent_term:get/1`.
- The message copier, the ETS copies and the encoding of ETS keys keep the
  work still to do on a heap-allocated stack, as the garbage collector does,
  so nesting depth costs memory instead of native stack. A message still
  copies shared subterms once.
- The ETS copies no longer build a temporary vector for each list, tuple or
  map. In a benchmark, inserting rows that hold lists, tuples or maps took
  about 30% less time and reading the table with `ets:tab2list/1` about 50%
  less; sending, spawning and rows of plain values were unchanged.
- The `copy_deep_nesting` fixture sends, captures and stores 200,000-level
  iolists, tuples and maps, and sends and captures closure chains, natively
  and on BEAM. Comparing such terms, using one as an `ordered_set` key, and
  `term_to_binary/1`, `erlang:phash2/1` or `iolist_to_binary/1` on them can
  still crash; [known limits](docs/KNOWN_LIMITS.md) gives the depths.

## Unmatched try-of clauses keep the unmatched value in their error

- When no `try ... of` clause matches, Nera now raises
  `error:{try_clause, Value}` with the try body's unmatched result, as on
  BEAM. Previously it raised the bare atom `try_clause`.
- The exception still bypasses that try's own catch clauses, and any
  `after` body runs once before an enclosing handler receives the error.
- The `try_clause` fixture checks unmatched terms, failed guards, matching
  clauses and exception handling natively and on BEAM.

## error/3 compiles and raises its reason

- `error(Reason, Args, Options)` and `erlang:error(Reason, Args, Options)`
  now compile and raise `error:Reason`, as on BEAM OTP 29. Previously a
  direct call failed to build as unresolved `erlang:error/3`, and dynamic
  calls raised `error:undef`.
- This also works through tail calls, `apply/3`, fun references and computed
  module or function names. As on OTP 29, arbitrary `Args` and `Options`
  do not change the exception class or reason.
- Nera accepts the `error_info` option used by OTP libraries, but does not
  retain that metadata or `Args` in its arity-only stacktrace frames.
- The `error_3` fixture checks these calls, argument evaluation and exception
  control flow natively and on BEAM.

## Uncaught errors include their stacktrace in exit reasons

- A process started directly with the native spawn BIFs that dies from an
  uncaught error now exits with `{Reason, Stacktrace}`, as on BEAM.
  Monitors receive it in `'DOWN'`
  messages, and linked processes receive the same reason, including a
  process trapping exits in an `'EXIT'` message. Previously they received
  only `Reason`, so a match on `{Reason, Stack}` could fail.
- The runtime uses the captured exception trace, including a trace supplied
  by `erlang:raise/3`. An explicit `exit/1` or `exit/2`, a normal return and
  a caught error are unchanged. Uncaught throws and stack-frame ordering
  are not changed.
- Processes started through the bundled `proc_lib` spawn wrappers are not
  covered: those wrappers catch errors and explicitly exit with the bare
  reason. Their behavior is unchanged.
- The `uncaught_error_exit` fixture checks monitor and link delivery,
  propagation through a non-trapping link, saved and empty traces, and
  explicit-exit controls, natively and on BEAM.

## Binary comprehensions reject bodies that are not bitstrings

- A binary comprehension whose body is not a bitstring now raises
  `error:badarg` at the iteration that yields it, as on BEAM:
  `<< (id(1)) || _ <- [a] >>` and `<< (id([1,2])) || _ <- [a] >>` raise
  `badarg`. Previously the comprehension joined its pieces like an iolist,
  so these returned `<<1>>` and `<<1,2>>`.
- The failing iteration's body runs first; no later filter or body runs.
  An exception raised by the body itself is kept.
- Programs that run on BEAM are unaffected.
- The `bin_comp_badarg` fixture runs these comprehensions natively and on
  BEAM.

## Float division by zero and float overflow raise badarith

- `/` with a zero divisor, `0.0` and `-0.0` included, now raises
  `error:badarith`, as on BEAM. Previously `1 / 0` and `1.0 / 0.0` returned
  an infinite float, which prints as `inf`, and `0.0 / 0.0` returned `NaN`.
- `+`, `-`, `*` and `/` whose float result is beyond the float range now
  raise `error:badarith`: `1.0e308 * 10.0` and `1.0e308 + 1.0e308` no longer
  return `inf`. This holds for literal operands too, which the compiler had
  folded into an infinite constant.
- An integer too large for a float, such as `1 bsl 1100`, now raises
  `badarith` in float arithmetic, as on BEAM. Previously it became an
  infinite float, so `1 / (1 bsl 1100)` returned `0.0`.
- The error reaches a `try` handler, makes a guard fail and stops a process
  outside `try`, like any other `badarith`. Results that stay finite,
  underflow to zero included, are unchanged.
- A list or binary comprehension now stops at the first filter that is
  `false`, as on BEAM, so `[X || X <- L, X /= 0.0, 1 / X > 0]` never divides
  by zero. Previously every filter ran for every element, and a later filter
  could raise or have side effects for an element an earlier one rejected.
- The `float_arith_badarith` fixture covers these cases and runs natively
  and on BEAM.

## Supervisors stop with their parent and stop their children in order

- A supervisor now stops when its parent, the process that started it with
  `start_link`, exits or sends it an exit signal, and exits with the
  parent's reason, as in OTP. Previously it ignored the signal, because it
  traps exits, and kept running.
- Before a supervisor exits, whether its parent stopped it, its restart
  limit was reached or a child failed to start, it now stops its running
  children one by one, the last started first, by each child's shutdown
  setting: `brutal_kill` kills the child, a time in milliseconds sends
  `shutdown` and kills the child if it is still running after that time,
  and `infinity` waits. A child that stops with another reason is logged.
  Previously the children stopped only through their link to the
  supervisor, so a child supervisor or a child that traps exits kept
  running after its supervisor was gone.
- A supervisor checks every child spec before it starts any child, as OTP
  does, and fails the start with `{error, {start_spec, Error}}` for an
  invalid one, such as a shutdown setting that is not `brutal_kill`,
  `infinity` or a non-negative integer, or a duplicate id. Previously a
  malformed spec failed the start only after the children before it had
  started, and an invalid shutdown setting was accepted.
- A `gen_server` that traps exits now stops with its parent's reason, after
  `terminate/2`, when its parent exits or sends it an exit signal, as in
  OTP. Previously the signal reached `handle_info/2`.
- `terminate/2` is optional, as in OTP: a `gen_server` that does not export
  it now stops with its reason instead of crashing with `undef`.
- `module_info(exports)` of a module compiled with `-compile(export_all)` now
  lists every function, as on BEAM, so a `gen_server` that exports
  `terminate/2` only through `export_all` still has it called. Previously
  the list held only the functions named in `-export`.
- The new `supervisor_shutdown` fixture runs natively and on BEAM.

## error/2 raises its reason instead of undef

- `error(Reason, Args)` and `erlang:error(Reason, Args)` now raise
  `error:Reason`, as on BEAM. Previously they raised `error:undef`:
  `try error(x, [a]) catch C:E -> {C, E} end` returned `{error, undef}`
  instead of `{error, x}`. The same holds for `apply(erlang, error, [R, A])`,
  `fun erlang:error/2` and a call through a computed module.
- The bundled `queue` module raises its errors this way, so
  `queue:get(queue:new())` now fails with `error:empty` and a bad queue
  argument with `error:badarg`, as on BEAM, instead of `error:undef`.
- As on BEAM, `Args` may be any term and does not change the class or the
  reason. Nera's stacktrace frames record only arities, so the arguments do
  not appear in the top frame as they do on BEAM.
- The `error_2` fixture covers these calls and runs natively and on BEAM.

## A dead process's name is free before its exit signals arrive

- When a registered process exits, its name is now free before any linked
  process gets its `'EXIT'` or any monitoring process gets its `'DOWN'`, as
  on BEAM. Previously the runtime delivered the signals first and freed the
  name afterwards, so a process woken by the signal on another scheduler
  could still find the name taken: `register/2` raised `badarg`, and a
  supervisor restarting a named child right after its `'EXIT'` could get
  `{error, {already_started, DeadPid}}`. The supervisor logged the failed
  restart and tried again, and each try counted against its restart limit.
- This holds for every way a process exits, including a process killed
  because a process linked to it died.
- The `register_freed_before_signal` fixture registers the name again the
  moment the first signal arrives, in each of these cases, and restarts a
  supervisor's named child 100 times; it runs natively and on BEAM.

## An error in a try body reaches the handler before later code runs

- Inside `try`, an arithmetic or bitwise operator, `and`/`or`/`xor`, a
  unary `-`, `bnot` or `not`, a map update, a send, `spawn/3`, a list
  comprehension or a `throw/1` in the middle of the body now goes to the
  handler at once, as on BEAM. Previously the rest of the body still ran: in
  `try _ = 1 + id(a), self() ! sent catch error:badarith -> ok end`, the
  message `sent` was delivered, and a later `receive` could take a queued
  message.
- The handler now sees the first error. Previously a later operation could
  replace it: `try X = 1 + id(a), element(X, {1}) catch C:E -> {C, E} end`
  gave `{error, badarg}` instead of `{error, badarith}`.
- A map update evaluates every key and value before it applies any field,
  as on BEAM, so a value's side effects happen even when the update then
  fails with `badmap` or `badkey`, inside or outside `try`.
- Outside `try`, a send that fails with `badarg`, such as one to a name
  that is not registered, a `spawn/3` that fails with `badarg` and a
  `throw/1` now stop the process at once. Previously the code after them
  still ran.
- A `try` body now checks for an error after each such operation with an
  inline status read instead of a runtime call.
- The `try_operation_short_circuit` fixture covers these cases and runs
  natively and on BEAM.

## try ... after runs its cleanup when an exception leaves the try

- A `try ... after` now runs its `after` body when the body, an `of` clause
  or a catch clause raises, and then raises the same exception again with its
  class, reason and stacktrace, as on BEAM. Previously, when no handler around
  it was in the same function, the exception left at once: in
  `f() -> try error(boom) after self() ! cleaned end.` called from another
  function's `try`, the caller saw `error:boom` but `cleaned` was never sent.
  A process with no handler left also skipped its cleanup before exiting.
- An exception raised by the `after` body itself replaces the one being
  raised again, as on BEAM: `try error(first) after throw(second) end` raises
  `throw:second`.
- The `after` body now runs with no exception pending. Inside another `try`,
  a `receive ... after T` in a cleanup block now waits for its timeout, and a
  receive with an invalid timeout there raises `timeout_value` rather than the
  body's earlier error.
- The `try_after_reraise` fixture covers these ways out and runs natively and
  on BEAM.

## An invalid receive timeout raises only when the receive would wait

- A `receive` whose `after` value is not a valid timeout (`infinity` or an
  integer from 0 to 4294967295) now receives a matching message already in
  the mailbox, as on BEAM: `self() ! x, receive X -> {got, X} after foo ->
  tmo end` returns `{got, x}`. Previously the value was checked before the
  mailbox scan, so this raised `timeout_value`.
- When no message matches, the receive still raises `error:timeout_value`
  at once, without waiting for a later message, and leaves the queued
  messages in the mailbox. `try`, `catch` and an uncaught exit see the same
  error as before.
- Inside `try`, an error raised by the `after` expression itself, such as
  `after (1 div Z) -> ...` with `Z` zero, is now caught as that error
  (`badarith`) even when the mailbox is empty. Previously the receive
  replaced it with `timeout_value`.
- The `receive_timeout_domain` fixture now asserts this order and runs
  natively and on BEAM.

## rand can be seeded, with OTP 29's algorithms

- `rand` is now OTP 29's module ported to Nera: `seed/1,2`, `seed_s/1,2`,
  `export_seed/0`, `export_seed_s/1`, `uniform/0,1`, `uniform_s/1,2`,
  `uniform_real/0`, `uniform_real_s/1`, `bytes/1`, `bytes_s/2`, `normal/0,2`,
  `normal_s/1,3`, `shuffle/1`, `shuffle_s/2`, `jump/0,1` and the `mwc59` and
  `splitmix64` utilities, for every OTP algorithm. A seed gives the same
  numbers, states and errors as on OTP 29. Before, `rand:uniform/1` was a
  runtime built-in that no seed controlled, and no other rand function
  existed.
- `math:exp/1`, `math:log/1` and `math:pow/2` are available, raising `badarg`
  and `badarith` as OTP does. rand's normal and real draws call them.
- `trunc/1`, `round/1`, `ceil/1` and `floor/1` return the exact integer for
  floats beyond 2^63 in magnitude; they returned 2^63 - 1 or -2^63. rand's
  `exs64`, `exsplus` and `exs1024` algorithms depend on it for large ranges.
- Every program compiles the stdlib modules, so this one has a cost: on an
  Apple silicon Mac, a trivial program takes about 0.1 s longer to build, and
  its executable grows from 3.8 MB to 4.3 MB. `rand:uniform(100)` takes about
  145 ns instead of 24 ns. A normal draw takes about 2 µs (37 ns on BEAM),
  because each draw rebuilds its 256-entry lookup table: Nera has no constant
  literal storage.
- The `rand_regression`, `math_exp_log_pow` and `float_integer_large` fixtures
  run natively and on BEAM. `scripts/generate-rand-regression.escript`
  regenerates rand's expected values on OTP 29.
- Cowlib 2.22.0's seeded date property now runs natively: PropEr's
  `rand:seed/2` controls the draws, and 6,000 trials per engine give the
  same traces natively and on BEAM.

## Atoms print quoted under ~w and ~p

- `io:format/2` and `io_lib:format/2` write atoms with single quotes where OTP
  does, under `~w`, `~p`, `~W` and `~P`: `{'EXIT',bye}`, `'Foo'` and
  `'hello world'` printed bare before, which do not read back as the same term.
- Quotes follow OTP's rules: an atom stays bare only when it starts with a
  lowercase letter, holds only letters, digits, `_` and `@`, and is not a
  reserved word, so `'after'`, `'maybe'` and `'else'` are quoted too. Quotes,
  backslashes and control characters are escaped, and characters above 255
  print as `\x{...}` unless the `t` modifier is given.
- The `io_format_atom_quoting` fixture runs natively and on BEAM.

## Message timers without a thread each

- `erlang:send_after/3` and `erlang:start_timer/3` no longer start an OS
  thread per timer. Each pending timer kept a thread until it fired or was
  cancelled. macOS allows 4,096 threads per process, so a program with
  about 4,000 pending timers failed to start the next one and aborted (exit
  status 134). Cowlib's HTTP/2 state machine starts two 5-second timers on
  each side of a connection, so a loop of 3,000 client-server exchanges
  aborted the program.
- Pending timers now wait in one registry ordered by deadline. The runtime's
  timer thread, which already ended `receive ... after` waits, delivers them.
  A program holding 200,000 pending timers runs with the same 13 threads as
  one holding none, and a Cowlib HTTP/2 exchange takes about 65 µs instead
  of 280 µs.
- On macOS that thread waits with the kqueue timer that fires on time at any
  priority, so a 37 ms `start_timer` message is no longer 64 ms late at
  utility priority and 82 ms late at background priority.
- `cancel_timer/1,2` results are unchanged: the milliseconds left, or `false`
  once the message is delivered. A cancellation that loses to a delivery
  still returns only after the message is in the receiver's mailbox.
- The `many_pending_timers` fixture holds 50,000 pending timers natively and
  on BEAM. `scripts/test-native-timer.py` adds a `start_timer` case.
  `benchmarks/cowlib_bench.sh` includes the HTTP/2 machine check again.

## erlang:max/2 and min/2 return an argument unchanged

- `erlang:max/2` and `min/2` now return one of their two arguments
  unchanged, the first one when the two compare equal, as on BEAM:
  `max(2, 1.5)` is `2` and `max(1, 1.0)` is `1`. Previously a mixed integer
  and float pair turned the integer into a new float, so these returned `2.0`
  and `1.0`, and `min(1, 1.0)` returned `1.0`.
- An integer and a float now compare exactly, as with `<`:
  `max(9007199254740993, 9007199254740992.0)` returns the integer, which is
  larger. Previously the integer was rounded to a float first, so an integer
  above 2^53 could compare equal to a smaller float.
- The `max_min_numbers` fixture runs natively and on BEAM.

## Cowlib 2.22.0 cookie and date upstream suites run natively

- Cowlib 2.22.0's original `cow_cookie` and `cow_date` EUnit suites pass
  through `nera test` with OTP's EUnit, 157/157 and 27/27 as on BEAM, with no
  skipped or changed assertions. The Linux workflow runs both.
- `filename:flatten/1` is exported, as in OTP. OTP's EUnit server calls it, so
  native EUnit projects failed to build with "function `filename:flatten/1` is
  not exported".
- `~W` and `~P` print the term cut at the given depth, as OTP does, instead of
  the literal text `~W` or `~P`. EUnit's reporter passed that text to
  `io:fwrite/2` again and failed with `badarg` when it reported a cancelled
  test group.
- A process in `receive ... after` could wait forever. A sender cancelled the
  receiver's timer after queueing it, when the receiver could already be in a
  later timed receive, and a late registration could replace a newer timer.
  Senders now leave the timer to the worker that runs the process, and the
  timer is registered before the wait becomes visible.
- A program could exit with status 0 while a process that had just exited
  still had to deliver its EXIT or DOWN signal. The idle check now waits for
  exit cleanup to finish.
- With these three scheduler fixes, the native `cow_cookie` run no longer
  hangs or stops early: about 1 run in 30 did before, and 1,200 consecutive
  runs pass after. Runtime unit tests replay each ordering.
- The `filename_flatten` and `io_format_depth` fixtures run natively and on
  BEAM. The Cowlib harness takes `--pin 2.22.0` beside the default 2.20.0 pin.
- Cowlib's date property still cannot run natively: `rand:uniform/1` is a
  built-in that `rand:seed/2` does not control.

## 0.1.0 and earlier history

## ets:new/2 returns the name of a named table

- `ets:new(Name, Options)` with `named_table` now returns `Name`, as on
  BEAM. Previously it returned an integer, so the common
  `?MODULE = ets:new(?MODULE, [named_table, ...])` match failed with
  `{badmatch, 1}`; Cowboy's `cowboy_clock:init/1` stopped there.
- Only a table created with `named_table` is reachable by its name. A table
  created without it no longer takes the name, so creating or deleting one
  leaves a named table with the same atom in place, and a named table may
  now be created after an unnamed one with the same atom.
- A lookup by table name no longer holds the name lock while it waits for
  the table lock. Process-exit cleanup takes the two locks in the other
  order, so the two could block each other and every later ETS call.
- When two processes create the same named table at once, only one now
  succeeds; the other gets `badarg`, as on BEAM. Previously both could
  succeed.
- The `ets_named_table_return` fixture runs natively and on BEAM; runtime
  unit tests cover the name's release on owner exit, the lock order and
  concurrent creation.

## Supervisor child start results and ignore

- `supervisor:start_link/2,3` now fails with
  `{error, {shutdown, {failed_to_start_child, Id, Reason}}}` when a child does
  not start, as in OTP, instead of logging the error and starting without
  that child. The children after it are not started. A registered name is
  released first, and a linked caller that does not trap exits exits with
  that reason.
- A child's start result is read as OTP's supervisor reads it: `{ok, Pid}`
  or `{ok, Pid, Info}` with a pid starts the child, `ignore` keeps it as not
  running (a temporary child is dropped), `{error, Reason}` gives Reason and
  any other value gives that value. A thrown value is the start function's
  return value; an exit gives `{'EXIT', Reason}` and an error
  `{'EXIT', {Reason, Stacktrace}}`. Before, `ignore` failed the supervisor
  with `case_clause`, an exit failed it with the exit reason, an error with
  `{Reason, Stacktrace}` and a throw with `{{nocatch, Value}, Stacktrace}`.
- A restart that fails is tried again once the messages already waiting are
  handled, and each try counts against the restart limit; past the limit the
  supervisor exits with `shutdown`, as in OTP. Before, the child was left
  stopped. A restart that returns `ignore` now keeps the child as not
  running; before, it crashed the supervisor.
- When init/1 of a gen_server or a supervisor returns or throws `ignore`,
  `gen_server:start/3,4`, `gen_server:start_link/3,4` and
  `supervisor:start_link/2,3` return `ignore`, as in OTP, instead of
  `{error, ignore}`. The process exits normally, so a linked caller that does
  not trap exits gets `ignore` too.
- `application:start/1,2` returns
  `{error, {bad_return, {{Mod, start, [Type, []]}, Value}}}` when the
  application's `start/2` returns a value it does not accept, `ignore`
  included, as in OTP, instead of crashing with `case_clause`.
- The new `supervisor_child_start` fixture and the extended
  `gen_server_init_crash` fixture run natively and on BEAM. The new
  `application_start_ignore` fixture runs natively.

## Garbage collection of deeply nested terms

- A process holding a list nested hundreds of thousands of levels deep in
  head position, such as an iolist built by prepending (`[Acc, Chunk]`),
  now survives garbage collection, as on BEAM. Previously the collector
  copied list heads recursively on the native stack, and the program died
  with a bus error once a collection copied about 13,000 levels.
- Tuples, maps and closure environments nested the same way survive too.
  Long lists kept working, since the collector already followed list tails
  in a loop.
- The collector now keeps the slots it still has to copy on a heap-allocated
  work stack, so nesting depth costs memory instead of native stack. Objects
  are copied in the same order as before, and list cells with immediate heads
  are still copied in one loop, so full collections of a 1,000,000-element
  integer list stay within a few percent of their previous time.
- The `gc_deep_nesting` fixture collects a 200,000-level iolist, tuple, map
  and closure chain, on request and from allocation, natively and on BEAM.
  Storing such terms in ETS, comparing them with `<` or `==`, sending them
  to another process, capturing them in a spawned fun, and
  `term_to_binary/1`, `erlang:phash2/1` or `iolist_to_binary/1` on them can
  still crash; [known limits](docs/KNOWN_LIMITS.md) gives the depths.

## gen_server and supervisor start when init/1 fails

- `gen_server:start_link/3,4`, `gen_server:start/3,4` and
  `supervisor:start_link/2,3` no longer wait forever when init/1 raises,
  exits or returns a value they do not accept. The caller monitors the new
  process from the moment it is spawned, as OTP's `proc_lib` does, and gets
  `{error, Reason}` when it traps exits or did not link. A linked caller that
  does not trap exits exits with Reason, as on BEAM.
- Reason is BEAM's: `{Error, Stacktrace}` for an error, the exit reason for an
  exit, `{bad_return_value, Value}` for a gen_server and
  `{bad_return, {Mod, init, Value}}` for a supervisor. A thrown value is
  init/1's return value, as in OTP. The failure is also written to the error
  log, except an exit or `{stop, Reason}` whose reason is `normal`,
  `shutdown` or `{shutdown, _}`.
- When a gen_server's init/1 returns `{stop, Reason}`, the new process now
  exits with Reason, as in OTP, so a linked caller that does not trap exits
  exits too. When it returns `{error, Reason}`, the caller gets
  `{error, Reason}` and the process exits normally, as on OTP 26 and later.
  A supervisor's init/1 returning `{stop, Reason}` gives
  `{bad_return, {Mod, init, {stop, Reason}}}` and throwing it gives
  `{error, Reason}`, as in OTP. A throw from a child's start function fails
  the supervisor's start instead of being read as init/1's return value.
- A name that is already registered gives
  `{error, {already_started, Pid}}`, as in OTP, instead of
  `{error, badarg}`. init/1 is not run.
- A registered name is released before the caller gets the answer, and the
  caller keeps no `'EXIT'` or `'DOWN'` message from the failed start, as on
  OTP 26 and later. This also holds when a supervisor's flags are invalid or
  a child crashes while the supervisor starts.
- After `demonitor/1,2`, no `'DOWN'` message for that monitor arrives, as on
  BEAM. Before, a process that exited at the same moment could still deliver
  one.
- Previously a supervisor, which traps exits, hung while starting a child
  whose init/1 crashed. It now gets the child's `{error, Reason}`, logs it and
  goes on with its other children; OTP instead fails the supervisor's start
  with `{shutdown, {failed_to_start_child, Id, Reason}}`.
- The `gen_server_init_crash` fixture runs natively and on BEAM.

## Unsafe variables rebound by funs and comprehensions

- A name bound in only some branches of a `case`, `if`, `receive` or `try`
  is no longer reported as unsafe when a later fun head, named fun or
  comprehension generator binds it again, as in `[K || K <- L]`,
  `<< <<K>> || <<K>> <= B >>`, `fun(K) -> K end` or
  `fun K(0) -> 0; K(N) -> K(N - 1) end`. erlc binds those names afresh and
  compiles such code; `nera check` and `nera build` now accept it too.
- Reads that still reach the enclosing name keep the
  `variable 'K' unsafe in '...'` error, as in erlc: a fun body, guard or
  other clause whose head does not rebind it, a map key or binary size in a
  fun head, a comprehension body or filter where no generator rebinds it,
  and a generator source, as in `[K || K <- K]`.

## Atoms ordered by name

- Atoms now compare by their names, as on BEAM, whatever order they were
  created in: `zebra < apple` is false and `lists:sort([zebra, apple, mango])`
  returns `[apple, mango, zebra]`. Previously atoms compared by their atom
  table index, which follows creation order, so results depended on which
  atoms a program mentioned first.
- This applies wherever terms are ordered: `<`, `>`, `=<`, `>=` and guards,
  `lists:sort/1,2`, `usort/1`, `max/1` and `min/1`, tuples,
  lists and maps that contain atoms, and `ordered_set` ETS tables with atom
  keys. A sorted key list of Cowlib's server-sent event map now matches BEAM.
- Names compare as UTF-8 bytes, a name before every longer name that starts
  with it, which is BEAM's order for Unicode atoms too.
- `erlang:max/2` and `min/2` follow the term order for every pair that is not
  two numbers, and return the first argument when the terms are equal.
  Previously they compared raw term words, so `max(zebra, apple)` and
  `max(1, foo)` could return the wrong term.
- Atom equality is still one integer comparison. Atom names are now read
  without a lock, and an order key made from each name's first eight bytes
  decides most comparisons.
- The `atom_order` fixture runs natively and on BEAM.

## Receiving the message []

- A process now receives the message `[]` like any other message, and the
  messages queued after it are still received, as on BEAM. Previously the
  mailbox scan used `[]` to mean "no more messages", so `receive X -> X end`
  timed out on a `[]` message and on every message behind it.
- The scan now ends with a value that is never a term, and compiled
  `receive` checks for it with one inline comparison instead of comparing
  each message with `[]`.
- The `receive_nil_message` fixture covers `[]` first, in the middle and last
  in the mailbox, `[]` patterns and guards, `after 0` and no `after`,
  selective receive skipping it, and a waiting process woken by it, natively
  and on BEAM.

## Cowlib missing functions: maps iterators, binary:match/3, list_to_integer/2, rand:uniform/1

- `maps:iterator/1` and `maps:next/1` iterate every entry of a map and end
  with `none`; a non-map raises `{badmap, Term}` and a non-iterator `badarg`.
- `binary:match/3` accepts the `{scope, {Start, Length}}` option, including
  negative lengths; offsets in the result are relative to the whole subject.
  Unknown options and scopes outside the subject raise `badarg`.
- `list_to_integer/2` parses flat character lists in bases 2 to 36, with an
  optional sign and bignum results, and raises `badarg` on BEAM's inputs.
- `rand:uniform/1` returns an integer in 1..N for any positive integer N,
  bignums included, and raises `function_clause` for other arguments.
- Together these removed five of the 23 errors `nera check` reported on
  Cowlib 2.22.0. The `maps_iterator`, `binary_match_scope`,
  `bif_list_to_integer_base` and `rand_uniform` fixtures run natively and on
  BEAM.

## byte_size/1 through apply and fun references

- `byte_size/1` reached through `apply/2,3`, a variable module or function
  name (`M:byte_size(B)`, `erlang:F(B)`) or a fun reference
  (`fun byte_size/1`, `fun erlang:byte_size/1`, `fun M:F/1`) now returns the
  byte count, rounding a partial final byte up, as on BEAM. Previously these
  calls returned the bit count, so `apply(erlang, byte_size, [<<"abc">>])`
  was 24.
- These calls raise `badarg` for a term that is not a bitstring, as direct
  calls do.
- The `bif_byte_size_dynamic` fixture compares every call form with a direct
  call for binaries, sub-binaries and partial-byte bitstrings, and checks
  `badarg` for 20 terms that are not bitstrings, natively and on BEAM.

## Bound names in clause patterns

- A clause pattern naming an already-bound variable is a comparison, as in
  erlc: `T = id(0), case id(0) of T -> matched; _ -> other end` no longer
  warns that the `_` clause cannot be reached. This covers case, receive,
  `try ... of` and catch clauses, and names bound by a parameter, a block,
  a receive timeout, a case scrutinee, a generator or a fun's enclosing
  scope.
- Such a name is no longer reported unused when a block, a receive timeout
  or another expression bound it; a later `T = ...` match compares too.
- A catch clause catches everything only when its class is `_` or a fresh
  variable, so `catch error:_ -> a; _:_ -> b` and `catch X -> X; _:_ -> b`
  no longer warn that the `_:_` clause cannot be reached.
- A clause after a fresh variable, after a fun head that shadows an outer
  name, or after a catch-all of the same exception class, is still reported
  unreachable.

## Badarg from byte_size/1 and bit_size/1

- `byte_size/1` and `bit_size/1`, and their `erlang:`-qualified forms, now
  raise `badarg` for a term that is not a bitstring, as on BEAM.
  Previously they returned 0, so a list, atom, tuple, number or map looked
  like an empty binary.
- A guard that calls `byte_size/1` or `bit_size/1` on such a term now fails,
  so the next clause or guard alternative is tried. Previously
  `when byte_size(X) =< N` accepted any list, which made Cowlib 2.22.0's
  `cow_iolists:split/2` keep a whole iolist as one piece.
- Known gap: a comprehension filter such as `[B || B <- L, byte_size(B) > 0]`
  now raises `badarg` for an element that is not a bitstring. On BEAM such a
  filter is a guard and skips the element. Native filters that call
  `map_size/1`, `length/1` or `tuple_size/1` already raise the same way.
- The `bitstring_size_badarg` fixture runs these sizes, errors and guards
  in function heads, `case` and `if`, natively and on BEAM.

## binary:split with a list of patterns

- `binary:split/2,3` now accept a nonempty list of nonempty binaries as the
  pattern, as on BEAM. Each split is at the earliest match, taking the
  longest pattern at that offset, and `global` splits never overlap:
  `binary:split(<<"a\r\nb">>, [<<"\r">>, <<"\r\n">>])` returns
  `[<<"a">>, <<"b">>]`. Previously any list, even `[<<2>>]`, raised
  `badarg`, so Cowlib's `cow_sse:parse/2` failed on `<<"data: hi\n\n">>`.
- `binary:split/2,3` and `binary:match/2` read their patterns with the same
  rules. An empty list, an empty binary, an improper list, a non-binary
  element or a bitstring with a partial last byte raises `badarg`. A single
  bitstring pattern such as `<<1:3>>` now raises `badarg` in
  `binary:split/2,3` too, instead of being rounded up to a whole byte.
- The `binary_split_patterns` fixture runs Cowlib's line and field splits
  natively and on BEAM.

## zlib streams

- The `zlib` calls Cowlib's `cow_ws` and `cow_deflate` make now build and run
  natively: `open/0`, `close/1`, `deflateInit/2,6`, `deflate/2,3`,
  `deflateReset/1`, `deflateEnd/1`, `inflateInit/1,2`, `inflate/2`,
  `safeInflate/2`, `inflateReset/1`, `inflateEnd/1` and
  `set_controlling_process/2`. Previously every call failed with
  `module zlib is not available`, so Cowlib did not build.
- Streams are typed references backed by the pure-Rust `zlib-rs` crate, a new
  dependency of `nera-runtime`. They return OTP's error reasons
  (`not_initialized`, `already_initialized`, `data_error`, `stream_error`,
  `bad_windowbits` and the other `bad_*` reasons) and enforce the controlling
  process.
- The `zlib_streams` fixture runs the Cowlib patterns, context takeover and
  no_takeover resets, the `safeInflate` output limit, error reasons and
  dynamic calls, natively and on BEAM.
- Not yet covered: gzip inflate, preset dictionaries, `compress/1`, `gzip/1`
  and the other one-shot helpers. A closed stream keeps its small handle until
  the node exits; `close/1` frees the compression state.
## calendar:valid_date/1 and system-time conversions

- Add `calendar:valid_date/1`, `calendar:system_time_to_universal_time/2` and
  `calendar:universal_time_to_system_time/1`, which Cowlib's `cow_date` and
  `cow_cookie` call. Results and errors match OTP 29, including flooring of
  negative system times and `function_clause` for malformed dates.
- The `calendar_system_time` fixture runs natively and on BEAM.

## crypto:hash/2 and crypto:strong_rand_bytes/1

- `crypto:hash/2` now compiles and returns OTP 29's digest of any iodata for
  `md5`, `sha`, `sha224`, `sha256`, `sha384` and `sha512`, and
  `crypto:strong_rand_bytes/1` returns that many bytes from the operating
  system's secure generator. Previously `nera check` and `nera build` rejected
  them as unresolved functions, which blocked Cowlib's `cow_ws` and
  `cow_http_hd`; calls through `apply` raised `undef`.
- Unsupported digest types, data that is not iodata and a negative or
  non-integer byte count raise `badarg`. OTP 29 raises
  `{badarg, {File, Line}, Text}` for an unknown digest type, which native
  code reports as plain `badarg`. Other `crypto` functions and digest types
  are not available yet.
- The `bif_crypto_hash` fixture runs published digest vectors and these calls

## string:lowercase/1, string:slice/3 and filename:extension/1

- Add `string:lowercase/1` and `string:slice/3` as native BIFs and
  `filename:extension/1` as a project-owned stdlib function. All three
  previously failed to resolve, which is among the gaps keeping Cowlib 2.22.0
  from building.
- `lowercase/1` maps every Unicode scalar value like OTP 29 (checked over the
  whole range against BEAM); `slice/3` counts graphemes and follows OTP's
  handling of invalid UTF-8 in binaries; `extension/1` follows OTP's Unix rules.
- Known differences: `slice/3` decodes lists eagerly and returns flat codepoint
  lists; `extension/1` has no Windows backslash handling.
- New `string_lowercase`, `string_slice` and `filename_extension` fixtures run
  natively and on BEAM.

## unicode:characters_to_binary/2,3 and characters_to_list/1,2

- `unicode:characters_to_binary/2,3` and `unicode:characters_to_list/1,2` now
  compile and run natively, as on OTP 29. They accept `latin1`, `unicode`,
  `utf8`, `utf16`, `utf32` and `{utf16 | utf32, big | little}` input and output
  encodings: `unicode:characters_to_binary(<<233>>, latin1, utf8)` returns
  `<<195,169>>` and `unicode:characters_to_list(<<0,97>>, utf16)` returns `"a"`.
  Previously these calls were rejected at build time as unknown functions, which
  stopped Cowlib from building.
- Unconvertible and truncated input returns `{error, Converted, Rest}` or
  `{incomplete, Converted, Rest}`; unknown encodings and non-chardata raise
  `badarg`.
- The `unicode_encodings` fixture runs these calls natively and on BEAM.


## list_to_bitstring/1

- `list_to_bitstring/1` now compiles and returns BEAM's bitstring, joining
  bytes and bitstrings nested in lists bit by bit:
  `list_to_bitstring([<<1:3>>, <<2:5>>])` returns `<<34>>` and
  `list_to_bitstring([1 | <<5:3>>])` returns `<<1, 5:3>>`. Previously calls
  naming it directly failed to compile as an unresolved function, and calls
  through `apply` or variable module and function names raised `undef`.
- Direct, `erlang:`-qualified, `apply` and fun reference calls all use the
  runtime join that binary comprehensions already use, and raise `badarg`
  on the same inputs as BEAM.
- The `bif_list_to_bitstring` fixture runs these calls natively and on BEAM.

## Binary comprehensions with partial-byte bodies

- A binary comprehension whose body yields bitstrings that are not whole
  bytes now packs them bit by bit, as on BEAM:
  `<< <<X:4>> || <<X>> <= <<1,2>> >>` returns `<<18>>` and
  `<< <<B:1>> || B <- [1,0,1] >>` returns `<<5:3>>`. Previously both raised
  `badarg`, because the comprehension joined its pieces with
  `iolist_to_binary/1`, which accepts whole bytes only.
- Results above the inline binary size, and bodies taken from inside a
  larger binary, keep every bit.
- The `bin_comp_bits` fixture runs these comprehensions natively and on
  BEAM.


## Badmap from map_size/1 and maps:size/1

- `map_size/1`, `erlang:map_size/1` and `maps:size/1` now raise
  `{badmap, Term}` for a non-map, as on BEAM, including through `apply`,
  dynamic calls and `fun M:F/A` references. Previously they returned 0, so
  an atom, list, tuple or binary looked like an empty map.
- A guard that calls `map_size/1` on a non-map now fails, so the next clause
  or guard alternative is tried. Previously `when map_size(M) =:= 0`
  accepted any non-map as an empty map.
- The `map_size_badmap` fixture runs these sizes, errors and guards in
  function heads, `case` and `if`, natively and on BEAM.

## Bindings from receive timeouts

- A name bound in a `receive`'s `after` timeout expression can now be read
  after the `receive`, as erlc allows and BEAM runs. Previously
  `receive never -> ok after (T = id(0)) -> ok end, T` failed to compile
  with "variable 'T' is unbound"; it now returns 0. The name is bound
  whether a message clause or the `after` body ends the `receive`. Later
  patterns, guards, fun captures and fun-head map keys read it too, and a
  binary tail matched in the timeout can be read after the `receive`.
- As in erlc, the message clauses and the `after` body still cannot read a
  name the timeout binds. A later read is rejected unless every branch
  binds that name again on every path, or none binds it at all.
- The `receive_timeout_bindings` fixture runs these reads natively and on
  BEAM.


## Bindings exported from blocks and branches

- A variable bound inside `begin ... end`, or in every branch of a `case`,
  `if` or `receive` (its `after` branch included), can now be read after
  the expression, as on BEAM, also inside a fun in a record field default.
  Previously `case M of 1 -> Y = a; _ -> Y = b end, Y` failed to compile
  with "undefined variable", and so did reads in later bodies, binary
  constructions and fun captures.
- Map keys and binary sizes in fun heads and comprehension generators now
  use such a variable's value. Previously they compiled without an error
  but used no value: after `case W of true -> N = 16; _ -> N = 8 end`,
  `[V || <<V:N>> <= <<1, 2, 3, 4>>]` returned `[1,2,3,4]` instead of
  `[258,772]`, and `fun(<<V:N>>) -> V end` raised `function_clause`.
- Guards and later patterns now compare against the exported value.
  Previously a guard such as `when B > L` did not see it, and a later
  `{Y}` pattern or `Y = X` match bound a fresh `Y` instead of comparing.
  A binary tail bound in every branch, such as `Rest` in
  `<<1, Rest/binary>>`, is exported the same way.
- A name bound in a comprehension's first generator source, such as `Y` in
  `[X || X <- (Y = L)]`, now stays local to it, as on BEAM. Previously a
  later `Y = 2` compared against `L` and raised `badmatch`.
- A binary tail read inside a `maybe` block without `?=`, such as `Rest`
  from `<<_, Rest/binary>>` in `maybe id(Rest), ok end, Rest`, can still be
  read after the block. Previously the later read returned an undefined
  value.
- A variable bound in only some branches, or inside `try`, `maybe` or
  `catch`, is still rejected as unsafe.
- The `branch_export_reads` fixture runs these reads natively and on BEAM.

## Binary tails in guard sequences

- In a guard sequence `G1; G2`, when `G1` raises before it reads a binary
  tail bound by an earlier pattern (such as `K` in `<<_, K/binary>>`), `G2`
  now reads that tail as BEAM does. Previously `G2` compared an undefined
  value, so `if element(1, M) =:= K; K =:= <<"k">> -> b; true -> c end`
  returned `c` for a map `M`. This applied to `if`, `case`, function head,
  `receive`, `try` and `maybe ... else` guards.
- One regression fixture covers `if`, `case`, function head and `receive`
  guards, with the clause body and a read after the expression, on native
  Nera and on BEAM.

## On-time receive timeouts

- A native `receive ... after N` (and so `timer:sleep/1`) now resumes about
  1 ms after N on macOS, at normal, utility and background priority, in the
  main process or a spawned one. macOS postponed the timer thread's timed wait
  when the program ran at utility or background priority (timer coalescing):
  a 37 ms timeout resumed about 67 ms late at utility priority and 93 ms late
  at background priority, and five 10 ms waits in a row took about 200 ms and
  475 ms. At normal priority it resumed 3–5 ms late, and the five waits took
  60 ms. Receive deadlines now use a kqueue timer that macOS fires on time;
  the timer thread's idle wait stays coalescable.
- A timer registered while the timer thread was computing its next sleep could
  lose its wake-up, then fire only at the earlier deadline or after the 100 ms
  idle wait. Wake-ups now stay pending until the timer thread waits.
- `scripts/test-native-timer.py` measures the delay from a program's output
  just before a `receive after` to the timeout's output, in the main process, a
  spawned process and a loop of waits, at each priority on macOS.
- `erlang:send_after/3` and `erlang:start_timer/3` still use an ordinary timed
  wait and can be late at background priority on macOS. Linux and Windows
  timing was not measured.

## Improper lists in lists key searches

- `lists:keyfind/3`, `lists:keymember/3` and `lists:keysearch/3` now raise
  `badarg` when the list argument is not a list, or when the search reaches
  an improper tail before finding the key, as on BEAM. Previously they
  returned `false`, so a wrong argument looked like a missing key. A match
  found before an improper tail is still returned, because BEAM checks the
  tail only when the search reaches it.
- The key argument-error fixture covers non-list values, improper tails
  after short and 100,000-element walks, atom, integer, float and tuple keys,
  and hits before the tail, through direct, `apply`, dynamic and
  `fun M:F/A` calls, on native Nera and on BEAM.

## Argument errors in lists key functions

- `lists:keyreplace/4` and `lists:keystore/4` now raise `function_clause`
  when the replacement is not a tuple, as on BEAM. Previously both put it in
  place of a matching tuple, and `keystore/4` appended it when no key matched.
- `lists:keyfind/3`, `lists:keymember/3` and `lists:keysearch/3` now raise
  `badarg` for a position BEAM rejects: below 1, not an integer, or an
  integer of 2^59 or more (a bignum on 64-bit BEAM). Previously they
  returned `false`, so a bad position looked like a missing key.
- One regression fixture checks every error through direct, `apply`,
  dynamic and `fun M:F/A` calls, on native Nera and on BEAM.

## Explicit build inputs

- `nera build` and `nera check` with `.erl` files named on the command line and
  no `--src` now compile only those files, plus the stdlib and dependencies,
  whatever folder they run from. Previously the current folder's `tests/` was
  added too, so building `demo/serverless/handler.erl` from the repository root
  also compiled every fixture under `./tests` and failed on their unresolved
  calls. Builds given only `--deps-dir` follow the same rule.
- Project builds (`nera build`, `nera run` without file arguments) and `--src`
  builds still compile the project's `tests/`, as does the language server.
- A CLI regression runs the built compiler on an explicit file from a folder
  whose `tests/` cannot compile, and from an unrelated folder.

## Unused-variable warnings in pattern expressions

- Variables used only in map-pattern keys or binary sizes count as used.
  Unused-variable analysis now also includes sizes reading earlier segments
  of the same binary, in clause patterns and body matches (including chains).
  Truly unused map values, binary values and arguments still produce warnings.
- A shared diagnostic/native regression covers the HTTP stream lookup and
  prefix/tag extraction shapes, nested patterns, function and fun heads,
  case, receive and try/catch. The same fixture is checked against BEAM.

## Numeric equality in tuple-key updates

- `lists:keydelete/3`, `lists:keyreplace/4` and `lists:keystore/4` now match
  keys with `==`, as on BEAM. Integer and float keys with the same value
  match, including inside compound keys. Only the first matching tuple changes;
  `keystore/4` appends only when no key matches.
- These searches now skip non-tuples and tuples shorter than the requested
  position, rather than raising `badarg` for short tuples. All three public
  entries reject nonpositive or noninteger positions with `function_clause`.
- Shared map comparison now preserves exact map-key identity and canonical
  ordering, including nested integer/float and signed-zero distinctions.
  Corresponding map values still compare numerically with `==`. The correction
  also applies to sibling key searches, comparison operators and ETS ordered sets.
- The same native and BEAM regressions cover numeric equality, map-valued keys,
  preserved list order, misses, invalid positions and direct, apply, dynamic
  and remote-fun calls, plus shared comparison and ETS ordering.

## Negative binary-size formatting (2026-10-27)

- The formatter keeps required parentheses around negative binary sizes such as
  `<<_:(-1)/unit:256>>`. Previously it printed `<<_:-1/unit:256>>`, which the
  parser rejects, because the parsed negative number was treated as a bare
  primary literal. Binary construction and pattern sizes share the correction;
  ordinary positive sizes and segment values keep their existing formatting.

## Oversized binary patterns in debug builds (2026-10-26)

- Debug builds now compile enormous constant binary-pattern sizes, including
  `<<_:1152921504606846975/unit:256>>`, without an integer overflow panic.
  Pre-binding checks the size/unit product against the pattern compiler's
  nonnegative, below-2^60 range and uses an impossible-size placeholder for
  rejected sizes instead of wrapping in release builds. Matching still
  rejects these clauses; ordinary size/unit extraction is unchanged.
  Pre-binding and matching now share this checked-size policy and limit.
- Minimum-size sums also saturate when an enormous fixed prefix precedes
  a UTF-8, UTF-16 or UTF-32 segment, preventing a second debug overflow.
  Impossible clauses still reject, and ordinary UTF decoding is unchanged.
- A native regression covers case, function and fun heads, receive, try-of
  and catch patterns, with binary/bitstring segments and normal controls.

## Unbound fun and generator pattern inputs (2026-10-26)

- Map keys and binary sizes in fun heads and generators now report an
  unbound-variable compile error when their only binding comes from the same
  head, as erlc does. For example, `fun(K, #{K := V}) -> V end` and
  `[V || {N, <<V:N>>} <- Pairs]` are rejected instead of silently reading
  a nil key or using a default 8-bit size.
- Outer inputs, earlier-generator inputs, named fun self references and sizes
  reading earlier segments of their own binary remain accepted. A binding in
  a sibling argument, map value or separate binary cannot supply an input.
- Both list and binary comprehensions check both generator variants. These
  semantic errors remain errors with `--no-warnings`; sibling tuple elements
  or call arguments do not supply inputs.
- The AST diagnostic pass now recognizes `begin` bindings and common bindings
  from every `case`, `if` and `receive` branch. Direct ordinary body reads of
  those exports still fail during IR lowering with an undefined-variable
  error. When an export supplies a fun-head or generator map key or binary
  size instead, the build succeeds silently and the read falls back to a nil
  key or an 8-bit size. That silent fallback already exists on main. NERA-127
  tracks both export-lowering limitations. Case-scrutinee bindings are
  available inside its clauses and do compile correctly.
- Record defaults now reject any unbound variable, not only fun-head or
  generator inputs. An unbound default such as `-record(r, {a = X})` is a
  compile error even if the record is unused or its default is overridden.

## Binary segment specifier compatibility (2026-10-26)

- Binary segments now accept signed UTF types such as `<<X/utf8-signed>>`,
  as OTP 29 does. Irrelevant signedness and byte-order flags on float and
  binary segments are accepted too; they do not change the encoded value.
- Conflicting explicit types, signs, byte orders and units are compile errors
  with OTP's conflict message, instead of silently keeping the last value.
  `<<X/binary-utf8>>` reports "conflict in type specification for bit field:
  'utf8' and 'binary'". Repeated identical declarations remain valid.
- Binary aliases follow OTP's merging rules: `bytes` declares unit 8, while
  `bits` and `bitstring` declare unit 1. Plain `binary` supplies only a default
  unit, so `binary-bits` and `bits-binary` both use unit 1, but `bytes-bits`
  conflicts. String-pattern checks still take precedence as in OTP.
- The formatter preserves written specifier lists, including conflicting
  lists and the `bits`, `bitstring` and `bytes` aliases. Formatting cannot
  remove a conflict before compilation or insert an alias's implicit unit.
- Native regressions cover accepted lists in construction and matching, plus
  conflicting types in both positions. A formatter regression covers written
  lists in expressions and patterns.

## Typed string literals in binary patterns (2026-10-26)

- A string literal in a binary pattern with a size, or with a type list that
  names no UTF type, is now a compile error with OTP's message "a literal
  string in a binary pattern must not have a type or a size". Before,
  `<<"ab":16, R/binary>>` compiled and matched an 8-bit `"ab"`, and
  `<<X, "ab"/binary>>` matched any non-empty binary.
- As in OTP 29, explicit defaults such as `"ab"/integer` or `"ab"/big` are
  refused too, and the refused segment gets no other segment error. Default,
  `/utf8`, `/utf16` and `/utf32` string patterns, and strings in binary
  construction, are unchanged.
- The check covers every pattern position, including generators and record
  defaults, and module lowering refuses these patterns where lint does not
  run. Two native compile-error regressions cover both examples.

## Parenthesized remote-call targets (2026-10-26)

- Remote calls now accept parenthesized module and function expressions,
  including `m:(F)()`, `(M):f()` and `(module_name()):(function_name())(Args)`,
  as OTP does. A trailing call still applies the returned fun.
- Computed remote calls evaluate the module, function and then arguments,
  left to right, as OTP does. Fun calls also evaluate the callee before their
  arguments. An earlier target error keeps its reason and skips later effects.
- The formatter keeps required parentheses around computed remote targets,
  but prints argument-less module macro targets bare: `?MODULE:f()` and
  `?SERVER:call(Request)`. It also removes explicit module-target parentheses
  around these macros; multi-token definitions must supply their own grouping.
  Function macro targets keep parentheses, as in `m:(?F)(X)`, so formatting
  cannot select a parameterized `?F(X)` macro instead.
- A shared native/BEAM regression exercises both positions, computed targets,
  nested parentheses, zero- and multiple-argument calls, returned funs, effects
  and exception order, including same-function `try` handlers.

## Binary construction evaluation order (2026-10-26)

- Binary construction now evaluates every segment value and size, left to
  right and value before size, before it checks any segment, as BEAM does.
  `<<X:Neg, (1 div Z)>>` with a negative `Neg` and `Z = 0` raises `badarith`
  instead of the `badarg` of the earlier size, with or without `try`. This
  covers every segment check: integer, float and binary sizes, unsized
  binary sources and `/binary` strings.
- An empty string's dynamic size is also checked after every expression ran,
  as OTP's evaluator does; the OTP 29 compiler checks it where it appears.
- A shared native/BEAM regression compares 28 readings with OTP 29.

## Binary string construction widths and encodings (2026-10-26)

- A string in binary construction is now one segment per codepoint, each with
  the string's own size, unit, type and flags, as OTP documents:
  `<<"é":16>>` gives `<<0,233>>`, `<<"λ"/utf16>>` gives `<<3,187>>` and
  `<<"λ"/utf32>>` gives `<<0,0,3,187>>`. Endianness, surrogate pairs, sub-byte
  sizes, units and float types apply to every codepoint. Previously every
  string except `/utf8` was written as truncated 8-bit bytes.
- A dynamic size is evaluated once and checked like any segment size, even
  for an empty string: `<<"":N>>` raises `badarg` for a negative or
  non-integer `N`. A `/binary` or `/bits` string raises `badarg`, as on BEAM.
- Inside `try`, a segment size or value that fails, such as `1 div 0`, now
  keeps its own reason (`badarith`) instead of being reported as `badarg` by
  the segment check that followed it.
- Default 8-bit strings and `/utf8` strings are unchanged.
- `/utf16-native` and `/utf32-native` segments now use the machine's byte
  order when building and matching, as integer segments already did. They
  were big-endian before, so on little-endian machines such as arm64 and
  x86-64 they disagreed with BEAM.
- A shared native/BEAM regression compares 75 readings with OTP 29, in
  constant and runtime-built binaries, guards, `try` and comprehensions. It
  leaves out literal size 8 with a binary type or another unit, where OTP 29's
  compiler takes a byte shortcut that its own evaluator does not:
  `<<"ab":8/binary>>` gives `<<"ab">>` compiled but `badarg` evaluated.

## Binary-pattern string codepoints (2026-10-23)

- Binary-pattern strings now expand to Unicode codepoints instead of UTF-8
  bytes, both when checking a match and when binding the following segments.
  `<<"é">>` matches `<<233>>`, and `<<"λ"/utf8>>` matches `<<206,187>>`,
  in case expressions, function heads and match expressions, as on BEAM.
- Default 8-bit patterns containing characters above 255, including `\400`
  and `\777`, never match on OTP 29; they do not truncate like binary
  construction or match the characters' UTF-8 bytes.
- A shared native/BEAM regression covers Latin-1, octal boundaries, UTF-8,
  UTF-16/32 endianness, malformed/truncated input, following tails and shifted
  bit offsets, with ASCII/empty-string controls and an explicit completion marker.

## Private embedded runtime cache on Unix (2026-10-23)

- Standalone Unix compilers now extract embedded runtimes into an owner-only
  per-user cache directory. A cache hit requires a regular, owner-only archive
  owned by the effective user; shared-temp archives and symlinks are not reused.
  This prevents another local account from planting or modifying the archive
  used by a fallback build. Extraction refuses temporary-folder ancestry that
  other accounts can replace; normal system-owned sticky `/tmp` is supported.
  If the temporary root is unsafe or unavailable, the compiler instead creates
  a private `$HOME/.nera-runtime` cache. The account home must belong to the
  effective user and must not be writable by group or other users; its ancestors
  must also prevent rename-swaps. Linux namespace overflow ownership is tolerated
  for ancestors only, without relaxing their write/sticky permission checks.
- If another account preclaims the per-user directory name, or an unsafe entry
  obstructs the archive name, extraction uses a fresh private directory instead.
  The compiler creates disposable storage under the selected temp or home root,
  removes it after linking (including linker failures), and leaves the
  obstructing entry untouched. Content keys, concurrent atomic
  publication, and installed/workspace library precedence are unchanged.
- The home cache keeps its archives rather than pruning them: normally about
  30 MB per compiler build, with identical embedded runtimes sharing one archive.
  When no Nera build is running, users can manually delete the archives or
  `$HOME/.nera-runtime` itself; the next fallback build recreates what it needs.
- Windows retains account-temporary-directory caching. Symlink archive entries
  are treated as obstructions rather than followed.

## Exact list membership (2026-10-22)

- `lists:member/2` now uses exact (`=:=`) equality, as on BEAM. It no longer
  matches integers against numerically equal floats, including inside tuples,
  lists and maps. Positive and negative zero are distinct, as on OTP 27+.
- A shared native/BEAM regression covers mismatches, equal separately constructed
  values, empty lists, later exact matches and direct, dynamic, apply and fun
  calls. The key-search family keeps its numeric (`==`) equality.

## Exact process dictionary keys (2026-10-22)

- `put/2`, `get/1` and `erase/1` now use exact (`=:=`) key equality, as on
  BEAM. Integer and float keys such as `1` and `1.0` remain separate, including
  within tuples, lists and maps. Positive and negative zero keys are distinct
  as on OTP 27+; updating or erasing one key leaves the other unchanged.
- A shared native/BEAM regression covers missing keys, replacement and erasure
  return values, dictionary contents, equal separately constructed keys and
  direct, qualified, dynamic and fun calls.

## Process dictionary value filtering (2026-10-22)

- `get_keys/1` is now auto-imported and available as `erlang:get_keys/1`,
  including dynamic calls and fun references. It returns all process dictionary
  keys whose stored values are exactly equal (`=:=`) to the argument, without
  changing the dictionary. Result order is unspecified; `get_keys/0` is unchanged.
- Exact float comparison now distinguishes positive and negative zero, including
  inside compound values, as on OTP 27+. This also corrects the shared exact
  comparison used by `=:=`, `=/=`, pattern matching, map-key lookup and list
  subtraction. Float-literal patterns such as `f(0.0)` no longer match `-0.0`;
  numeric `==` is unchanged.
- A native/BEAM regression covers Ranch's active-child lookup, multiple matches,
  empty/missing matches, nested integer/float and signed-zero distinctions,
  compound values, binaries, arbitrary keys, state updates, erasure and isolation.

## Exact ends for dynamic binary patterns (2026-10-22)

- Binary patterns with dynamic segment sizes or variable-width UTF now reject
  surplus bits unless an explicit rest segment consumes them. The final size
  check is shared by heads, case, match, maybe, receive and generators.
- A generator such as `<<B:N/binary, N:8>> <- L2`, after `<<N:8>> <- L1`,
  uses the earlier `N` for its size and binds the new `N`, as on OTP 29.
  The input scopes already handled this; the missing end check incorrectly
  accepted longer candidates as well.
- A shared native/BEAM regression covers the requested results, list and binary
  comprehensions, filters, later generators, repeated names and exact ends
  across the shared pattern compiler's callers.


## OTP import resolution (2026-10-22)

- Align unqualified names with a reproducibly derived OTP 29.0.4 catalogue,
  separate from native availability. Missing implementations remain rejected
  in strict builds; deferred mode still requires explicit configuration.
- Honor global and selective `no_auto_import`, including compile-option lists,
  across calls, guards, fun references and optimized self/spawn/binary-size paths.
  Unqualified `throw` now follows the same resolution policy. Compiler-generated
  module metadata explicitly qualifies its error call so suppression and local
  overrides cannot alter it.
- Warn about local/import auto-import clashes as OTP 29 does. Reject shadowed
  or suppressed guard calls, retaining legal explicit `erlang` reimports.
  Report unsupported compiler-specific record forms explicitly.
- **Breaking source change:** the 13 former Nera-only auto-import signatures
  now require module prefixes. See `FEATURES.md` for the complete list.
  Qualified support is unchanged; the append-element regression now uses
  `erlang:append_element/2` without removing its behavioral assertion.

## Local node BIFs (2026-10-22)

- `node/1` is now auto-imported and available as `erlang:node/1`, including
  guards, dynamic calls and fun references. Local PIDs and references return
  `nonode@nohost`; other supported term types raise `badarg` in bodies and
  fail guards, including negated guards.
- `node/0` now has a runtime implementation returning the same local node,
  including in `node(Pid) =:= node()` guards. Ranch's `node(SupPid)` call
  in its `nodedown` exit can now compile. Ports and distributed identifiers
  remain unsupported.
- A shared native/BEAM regression covers live/dead PIDs, ordinary, monitor and
  atomics references, invalid arguments, direct/dynamic/fun calls and guards.
  
## Deferred tail byte sizes (2026-10-22)

- `byte_size/1` now rounds a deferred binary-pattern segment's bit count up to
  whole bytes, as on BEAM, instead of truncating a partial final byte.
  For example, `f(<<_:8,R/bits>>) -> byte_size(R)` returns `1` for `<<1,1:2>>`.
- The shared expression/guard shortcut covers `/bits`, `/bitstring` and
  `/binary-unit:N` tails, plus sized bitstring segments pre-bound by case,
  receive and try patterns. Empty and whole-byte segments keep their sizes;
  `bit_size/1` and rest-segment unit matching are unchanged.
- A shared native/BEAM regression covers byte boundaries, non-byte units,
  guards, pattern contexts, shifted/recursive tails and materialized values.

## Binary comprehension generators (2026-10-21)

- `<=` binary generators now consume a complete pattern per iteration in
  both list and binary comprehensions. Literal sizes, sizes bound earlier
  inside the comprehension, units, multiple segments, partial-byte sources
  and UTF encodings no longer become byte-list iteration.
- Literal and repeated-variable mismatches skip the consumed prefix. An
  incomplete final pattern ends iteration; non-bitstring sources raise
  `{bad_generator, Source}`, as on BEAM.
- Iteration advances an exclusive match cursor instead of copying unaligned
  tails, and binds innermost values without extracting each prefix twice.
  UTF readers account for a reused cursor's intra-byte offset in both pattern
  compilation and body extraction.
- Nonfinite float fields skip a complete element instead of ending iteration.
  Unsized binary/bitstring fields in `<=` patterns now fail at compile time,
  and generator patterns receive the existing segment-specifier checks. The
  lint reports each unsized field once, as OTP does, and walks every
  expression and pattern position, including callee expressions, guards,
  pattern sizes, map keys, `++` patterns and record defaults; module
  lowering refuses both unsized-field errors before any function is
  lowered, so embedded modules and error-discarding paths cannot bypass
  them.
- Float segment sizes are validated after scaling by the unit, so
  `<<X:1/float-unit:64>>` is accepted everywhere, as on BEAM.
- A shared native/BEAM regression covers sized patterns, nested mixed
  generators, filters, shadowing, mismatches and incomplete tails.

## Inputs to fun and comprehension patterns (2026-10-21)

- Map keys and binary sizes in fun heads and comprehension generator patterns
  now capture outer variables even when those variables appear only in the
  pattern. Later generators can read variables from earlier generators.
- Key reads keep the input binding when a pattern value shadows the same name,
  as in `K = k, [V || #{a := K, K := V} <- Maps]`. Binary sizes likewise read
  the input scope, except that earlier segments of the same binary are visible.
- Fun guards now read captured variables before selecting a clause, so
  `fun(X) when X > Limit -> ... end` can match using the enclosing `Limit`.
- List and binary comprehensions share capture analysis, and captured deferred
  binary tails are materialized before entering the helper function.
- A native/BEAM regression covers outer inputs, earlier generators, shadowing,
  multiple and nested funs, binary comprehensions, mismatch skipping and tails.

## Map-key BIF (2026-10-21)

- `is_map_key/2` is now auto-imported and available as `erlang:is_map_key/2`,
  including guards, negated guards, function bodies and dynamic calls.
- Both forms share `maps:is_key/2`'s exact key lookup. Non-map arguments now
  raise `{badmap, Map}` instead of returning `false`; in guards the exception
  makes the guard fail, including under `not`.
- A shared native/BEAM regression covers present/missing keys, exact key
  equality, invalid maps, guard recovery and the `cow_ws` negotiation guard.
  
## Binary rest segment units (2026-10-21)

- An unsized `/binary` pattern segment now matches only when its remaining
  bit count is divisible by eight, as in BEAM. Partial-byte tails reach the
  next clause, or raise `badmatch` in a match expression, instead of binding
  a bitstring. This applies even when the tail is unused or already bound.
- The check uses the remainder, not the whole input or its physical alignment:
  `<<_:3, Rest/binary>>` can still capture a whole-byte tail. Explicit `unit:N`
  requires a multiple of N bits; `/bits` and `/bitstring` keep their default
  one-bit unit.
- Native/BEAM regression coverage includes case clauses, function heads,
  match expressions, shifted and recursive tails, custom units, guards,
  receive, maybe and list generators.
  
## Bound variables in try-of and catch patterns (2026-10-21)

- `try ... of` and `catch Class:Pattern` now compare already-bound pattern
  variables with exact equality (`=:=`), as in BEAM, instead of accepting
  mismatches or overwriting outer variables. This includes bare names,
  compound patterns, binary segments and deferred binary tails.
- Catch class and reason patterns share one matching scope, so a bound class
  name or a name repeated between class and reason also constrains the match.
  Fresh names still bind, guards still run, and mismatches try the next clause
  or re-raise the original exception when no catch clause matches.
- Catch clauses use bindings from before the protected body, not body-only
  registers that an exception can leave unset. Try-of clauses still see
  variables bound by the body.
- A native/BEAM regression covers all catch dispatch shapes, integer/float
  distinction, nested patterns and preservation of outer binary values.

## Unicode string expressions (2026-10-21)

- String expressions now produce lists of Unicode codepoints, as on BEAM,
  rather than UTF-8 bytes. For example, `"λ"` is `[955]`, and `"\351"`
  is `[233]`. ASCII and empty strings keep their existing values.
- This also fixes literal Unicode padding in format strings. Octal string
  escapes from `\400` through `\777` now retain their codepoints instead of
  disappearing during parsing. List-string patterns already use codepoints;
  binary-string encoding rules are unchanged.
- A native/BEAM regression covers literal and escaped characters, adjacent
  strings, supplementary and combining characters, list operations, matching
  and formatted output.

## Atom conversion encodings (2026-10-21)

- `binary_to_existing_atom/2` and `atom_to_binary/2` now accept only `latin1`,
  `utf8` or `unicode`; other encodings raise `badarg` instead of being ignored.
- Latin-1 input maps each byte to one character, and Latin-1 output uses one
  byte per character, raising `badarg` for characters above 255. UTF-8 and
  `unicode` use UTF-8 bytes; the `/1` forms keep their UTF-8 defaults.
- Existing-atom conversion now rejects partial bitstrings instead of rounding
  them up. It shares `binary_to_atom`'s bounded decoder, but overlong names
  raise `badarg`, not `system_limit`, and missing names never create atoms.
- A native/BEAM regression covers all Latin-1 bytes, encoding validation,
  Unicode, sub-binaries, length boundaries and dynamic calls.

## Embedded runtime cache isolation (2026-10-21)

- Standalone compilers now cache the extracted runtime by the SHA-256 of
  their embedded compressed archive, rather than compiler version and build
  date. Compilers built on the same day with different runtimes no longer
  silently link whichever runtime was extracted first.
- Concurrent extractions use unique temporary files and publish only a
  complete archive with an atomic rename. If another extraction publishes
  first, reuse its archive even when replacing it fails (for example, while
  another Windows linker has it open). Installed and workspace runtime
  lookup still take priority; existing version/date cache files are ignored.

## Prompt native shutdown (2026-10-21)

- Native programs no longer start another reactor poll after receiving shutdown.
  When all processes have finished, the scheduler stops and wakes its workers
  without the idle termination-confirmation waits. Timer and file-worker shutdown
  notifications are synchronized with their wait locks to avoid missed wakeups.
- Existing timeout durations and liveness checks for live processes, messages,
  timers and I/O remain in place. A native regression checks full output, normal
  exit and median last-output-to-exit latency for five workloads with one worker
  and the default worker count; it does not promise a maximum exit latency.

## Bound variables in map pattern values (2026-10-20)

- A map pattern value that is an already-bound variable is now compared with
  `=:=`, as in BEAM. `#{a := X, b := X}` no longer matches
  `#{a => 1, b => 2}`. `f(X, #{k := X})`, `f(#{k := X}, X)` and
  `{X, #{k := X}}` fall through to the next clause when the values differ.
  `case`, `receive`, `maybe ... ?=` and `=` on `#{k := X}` with `X` bound
  before now fail instead of rebinding `X`.
- Previously the compiler copied the map value over the bound variable, so the
  match succeeded. Later code, including a function's remaining clauses and
  the code after a `case`, then read the map value instead of the original.
- In `=` and `maybe ... ?=` patterns, a variable bound before the pattern now
  keeps its binding while the pattern matches and after it fails. A later key
  or binary size in the same pattern reads it, as in
  `#{a := K, K := V} = M`, `{N, <<X:N/binary, _/binary>>} = T` and
  `{K, #{K := V}} = T`; such patterns previously failed to match or ignored
  the bound value. After a failed `=` inside `try`, the variable no longer
  reads as an undefined value in the handler or after the `try`.
- A bound binary tail kept as a deferred sub-binary, such as `K` in
  `f(<<_, K/binary>>, M)`, can now be compared as a map value and read as a
  map key, segment size or guard of the same match. This works in `case`,
  `receive`, `=`, `maybe ... ?=` and `maybe ... else`. Reading it there no
  longer uses up its definition, so other clauses, the other branch of a
  `maybe` or `receive`, and the code after the match still read the tail.
  These patterns previously crashed the compiler, raised `badkey` or
  ignored the bound value.
- Reading a bound binary tail in one branch no longer changes it for the
  other branches or the code after them. This covers a `receive` after body,
  an `if` clause or guard, a `try` body, `of` or `catch` clause, `catch Expr`
  and the right side of `andalso`/`orelse`. A later comparison or read of the
  tail previously used a value defined only in that branch: it returned a
  wrong result or an undefined value, or crashed the compiler.

## Bound variables in binary patterns (2026-10-20)

- A binary segment whose value is an already-bound variable now constrains
  the match with exact equality (`=:=`), as in OTP. This covers integer,
  float, UTF and sized or rest binary segments, and names repeated in one
  binary or across a tuple. Previously the match ignored the bound value and
  overwrote the variable: `<<X:8>>` with `X = 2` matched `<<1>>`.
- Fresh variables after a bound segment now bind in `case`, `receive`,
  `maybe`, match expressions and function heads. Previously
  `<<Boundary:Size/binary, "--", Rest/bits>>` with `Boundary` bound
  failed with `undefined variable: 'Rest'`.
- Comprehension generators: a binary pattern may reuse a name an earlier
  generator bound; the new binding shadows it, as in OTP. A later
  generator's segment size may name an earlier binary generator's variable;
  previously such a generator matched nothing.
- The Cowboy dependency check now passes Cowlib's `cow_multipart` and stops
  at `cow_ws` on `is_map_key/2`; see
  [COMPATIBILITY.md](COMPATIBILITY.md#cowboy-analysis--2026-10-20).

## Serverless demo status (2026-10-20)

- `docs/SERVERLESS_ERLANG.md` now states that `demo/serverless/` is a local
  demo and that no AWS Lambda runtime is qualified. It withdraws the
  unreproduced 26 ms / 2.2 MB / 1.4 MB figures and the concurrency and
  "2–4x cheaper" claims, and lists AWS's requirements and the steps that
  would qualify a Lambda function. The fictional DynamoDB application and
  the cross-language comparison tables are removed.
- `demo/serverless/build.sh` builds and runs the demo locally by default.
  `--package` writes `lambda.zip` only for a 64-bit Linux ELF executable and
  reports the architecture read from it; it previously packaged a macOS
  executable and suggested deploying it as `x86_64`. The unimplemented
  `--docker` option is removed. For testing,
  `NERA_SERVERLESS_PREBUILT_HANDLER` packages an existing executable
  instead of building one; Linux execution remains unverified.
- `build.sh` and `bench_cold_start.sh` now work from the repository root.
  `build.sh` builds the compiler with `--locked`, so it no longer rewrites
  `Cargo.lock`. The benchmark reports local process time and peak RSS
  without Lambda cost estimates.

## Undefined record patterns (2026-10-20)

- A pattern naming a record with no definition, such as `f(#nope{}) -> ok.`,
  is now an `undefined record 'nope'` error at that pattern in `nera check`,
  `nera build` and the language server. It previously panicked the compiler
  with `Pattern::Record` (exit 101), or reported an unbound field variable.
  This covers function and fun heads, nested patterns, `=` matches, `case`,
  `receive`, `try`, `catch`, `maybe` and comprehension generators.
- Record expressions with no definition now report the same
  `undefined record 'nope'` message instead of
  `unsupported expression: undefined record 'nope'`.

## binary_to_atom/2 (2026-10-20)

- Add the auto-imported `erlang:binary_to_atom/2` for direct, qualified,
  `apply` and fun-reference calls. `latin1` maps each byte to one character;
  `utf8` and `unicode` require valid UTF-8. Other encodings, non-binaries and
  bitstrings raise `badarg`; names over 255 characters raise `system_limit`.
  Like OTP, input over 255 Latin-1 bytes or 1,020 UTF-8 bytes raises
  `system_limit` before it is decoded or validated, so large binaries are
  not copied.
- `binary_to_atom/1` now shares this conversion as `binary_to_atom(B, utf8)`.
  It previously accepted bitstrings by rounding their last byte up and
  allowed names over 255 characters.
- The Cowboy dependency check now passes `cowboy_router` and stops at a
  separate Cowlib binary-pattern error; see
  [COMPATIBILITY.md](COMPATIBILITY.md#cowboy-analysis--2026-10-20).

## Nested record patterns and Cowboy analysis (2026-10-20)

- Desugar record patterns inside map values and string-prefix tails before
  pattern compilation. Cowboy 2.20.0's HTTP/2 stream-map patterns no longer
  trigger the `Pattern::Record` compiler panic.
- Cover tagged-tuple matching, aliases, omitted fields, repeated bindings and
  mismatches in native/BEAM regressions, plus structural IR verification.
- Keep Cowboy execution and full OTP compatibility outside this analysis fix;
  see the pinned analysis reproduction in [COMPATIBILITY.md](COMPATIBILITY.md).

## Locked release builds in paths containing spaces (2026-10-20)

- Pin the TiKV allocator wrappers and sys crate together to the upstream
  jemalloc 5.4.0 update, which includes its whitespace-safe build fix.
  Fresh `cargo build --release --locked` builds no longer need a space-free
  external target directory. No allocator is disabled or vendored.
- Export the prefixed allocator configuration with its C pointer ABI and
  retain that symbol when linking native programs. The old unprefixed
  configuration was not read by the allocator.
- Default to `tcache_max:4096,narenas:2` on non-Windows targets, adding
  `retain:false` only on macOS. Linux keeps jemalloc's retain default to avoid
  persistent VM map holes on 64-bit systems. Do not export a competing strong
  configuration symbol on Windows. Leave dirty/muzzy decay at jemalloc's
  defaults (10000/0 ms), without enabling background threads.
  The measured macOS profile reduces retained/cache/arena overhead, but two
  automatic arenas can increase contention and it is not a universal speed win.
  Users can override the profile at startup with `_RJEM_MALLOC_CONF`.
- Add fresh spaced-path build and native effective-option regressions,
  including the user override and rejected-option startup check.
- Validate locally on macOS. Complete Linux x86_64 and aarch64-linux-gnu
  compiler/distribution builds and execution remain unverified; cross-building
  runtime libraries alone is not native validation. GitHub CI remains paused.

## I/O field width and precision (2026-10-19)

- Share directive parsing between `io:format/2`, `io:fwrite/2` and
  `io_lib:format/2`, consuming static and `*` width, precision and padding
  fields before their values so later arguments remain aligned.
- Apply term/integer field padding and overflow, string truncation and
  adjustment, and BEAM-style `~f`, `~e` and `~g` decimal precision/rounding.
  EUnit's `[done in ~.3f s]` timing line now renders the duration.
- Preserve integer radix and padding support, including supplied/radix-prefixed
  integer forms. Accept mixed text/list/map-order modifiers and consume their
  arguments; map-order modifiers do not change output order yet.
- Match equal width/precision string adjustment and per-binary UTF-8/Latin-1
  fallback. Avoid debug overflow when `~g` selects scientific notation for
  large magnitudes. Cover Unicode fields, character/newline repetition, dynamic
  calls and invalid arguments against OTP 29.0.4. Pretty-printer line wrapping
  and depth controls remain unsupported.

## Cancellable message timers and Cowlib HTTP/2 machine validation (2026-10-19)

- Extend the external EUnit runner to `cow_http2_machine`, preserving its
  mailbox helper and full production dependency closure. Accept EUnit's real
  single-test summary without weakening duplicate/completion checks.
- Replace the `cancel_timer/1` stub and add `cancel_timer/2` with boolean
  async/info options. Serialize cancellation with delivery, release cancelled
  pending work immediately, and preserve already delivered messages.
- Cover direct/dynamic calls, remote funs, cross-process references,
  cancellation/delivery ownership and callback-failure cleanup with regressions.
- Record the complete original machine suite passing 1/1 on BEAM and native
  Nera, with no upstream PropEr properties at the pin and no normalization.

## Cowlib HPACK native validation (2026-10-19)

- Extend the external native EUnit runner to `cow_hpack`, retaining its functional
  helpers and resolving both HPACK headers from the pinned external source.
- Add a native PropEr scenario for the original raw/Huffman string properties,
  with reproducible generation, shrinking, seeded replays and exact typed traces.
- Accept digit separators in numeric literals and preserve numeric source
  spelling in formatted expressions and patterns, including floats and bigints.
- Expose the auto-imported `map_get/2` alias, including guard, dynamic-call and
  remote-fun behavior.
- Implement `garbage_collect/0` through suspension and a scheduler-safe full
  collection before resumption, and add `binary:longest_common_prefix/1` with
  complete input validation.
- Accept default-policy `max_heap_size` maps, return the previous normalized
  flags and verify both integer/map limits kill an allocating worker. Reject
  unsupported nondefault policies explicitly rather than ignoring them.
- Keep unrelated APIs and subsequent Cowlib modules outside this scope.

## Binary list domain and ETF allocation bounds (2026-10-17)

- Reject partial bitstrings in `binary_to_list/1` before converting padded
  bytes; preserve `bitstring_to_list/1` and byte-aligned heap/refc conversions.
- Reject impossible ETF list, tuple and map counts before reserving memory,
  using remaining input bytes as a conservative lower bound. Preserve empty
  containers, one-byte encoded terms, improper list tails and trailing data.

## Checked Unicode lists and direct binary window materialization (2026-10-17)

- Validate the full integer before Unicode scalar conversion, rejecting large
  values that previously aliased characters after truncation. Shared string and
  numeric-list conversions use this strict input domain; malformed numeric lists
  can differ from OTP 29's truncating behavior.
- Materialize shifted/partial windows directly into their final heap storage or
  owned refcounted buffer, preserving exact bits and zero padding. Retain the
  aligned sharing path and validate logical ranges before allocation.

## Binary closure captures and explicit BIF safety contracts (2026-10-17)

- Materialize deferred binary/bitstring windows once before capturing them in
  closures, rebind later uses, and isolate matching metadata between nested
  functions. Preserve ordinary cursor reuse outside escaping captures.
- Mark graph-reading Rust BIFs and raw-term formatting/conversion helpers unsafe,
  with explicit input layout, owner lifetime, immutability and GC/reentry
  requirements. Keep immediate-only operations safe; the C ABI is unchanged.

## Active TCP registration liveness (2026-10-16)

- Keep reactor registrations visible to scheduler termination detection from
  command enqueue through processing and publication of live poll registration.
  Release ownership on rejected/discarded commands and disconnected channels.
- Add three deterministic regressions for queued/in-flight active registration,
  successful handoff, re-registration, failure cleanup, cloned handles and
  shutdown with undrained commands. Preserve the existing wake coalescing path.

## Validated matching windows and allocation-free shifted copies (2026-10-16)

- Encapsulate matching bounds and their traced binary in a `repr(C)` descriptor;
  derive runtime and generated-code offsets from this layout. Check materialized
  ranges against the matching window before allocation and preserve exact bits
  when a window crosses heaps or processes, including fast refcounted sends.
- Transfer a mutable matching cursor only to an exclusive tail-call argument;
  materialize shared windows before forwarding, including nested argument uses.
- Copy shifted binary segments directly a destination byte at a time, preserving
  neighboring bits and overlap semantics without a temporary allocation. Keep
  the aligned bulk-copy path.

## Checked integer/binary segments and full integer decoding (2026-10-15)

- Reject invalid integer and binary segment values with `badarg`, including
  zero-width segments, instead of silently writing or retaining zero bytes.
  Check exact logical ranges and propagate caught and uncaught construction errors.
- Decode integer segments wider than 64 bits with bigint promotion, correct
  partial little/native-endian groups, and support zero-width signed integers.
- Validate dynamic pattern sizes and unit scaling before raw access, fail invalid
  sizes without raising, and check remaining bits after dynamic segments.
- Retain direct aligned 8/16/32/64-bit loads and inline valid size/source checks.

## Cowlib HTTP/1 and transfer-encoding upstream validation (2026-10-15)

- Extend the external EUnit runner to `cow_http1` and `cow_http_te`, preserving
  original recursive fragmentation helpers and the production dependency closure.
- Record 39/39 and 10/10 upstream assertions passing on BEAM and native Nera
  from merged main, with reproducible inventories and source/binary fingerprints.
- Fix premature scheduler shutdown while `send_after/3` / `start_timer/3`
  callbacks are pending. Register their work until message delivery and wake
  dispatch; keep receive-timer cancellation independent. Add minimal native/
  BEAM regressions and a Rust callback-lifetime test. EUnit timeout, failure,
  isolation and completion controls now pass; clarify the existing
  `cancel_timer/1` stub limitation in the feature table.
- Preserve timed-receive liveness while registering or dispatching an expired
  receive timer, using the published process wait reason until its wake is
  published. Add deterministic phase regressions, single-wake accounting and
  untimed-deadlock controls without timing-dependent sleeps.


## Checked floating segments and bit-offset access (2026-10-15)

- Reject nonnumeric float values and invalid segment widths instead of silently
  writing zero bytes. Validate dynamic widths before allocation and propagate
  construction errors through lexical handlers and uncaught process exits.
- Read and write IEEE 16/32/64-bit floating segments at arbitrary bit offsets
  through bounded borrowed windows, preserving neighboring bits and the aligned
  byte path. Validate logical lengths before any access.
- Support binary16 with direct f64 rounding, signed zero and subnormals; reject
  nonfinite encodings during matching, including wildcard float segments.
- Keep valid constant width checks at compile time and valid dynamic width/unit
  checks inline; malformed reads fail without allocating a replacement float.

## Unicode scalar validation and bounded bit access (2026-10-15)

- Validate the complete integer as a Unicode scalar before narrowing; reject
  oversized integers rather than encoding their truncated low 32 bits.
- Read and write UTF-8/16/32 at arbitrary bit offsets using borrowed, bounded
  windows. Preserve neighboring bits and reject truncated input or insufficient
  logical destination space before access, retaining direct aligned byte copies.
- Route UTF construction errors through lexical try/catch handlers.
- Cover scalar boundaries, offsets 0..7, big/little endian encodings, malformed
  sequences, refc-backed tails and release-mode range checks.

## Cowlib HTTP header properties with native PropEr (2026-10-15)

- Validate all 26 original header properties with native PropEr against BEAM:
  600 passing trials each per engine, three seeds repeated cumulatively, and
  identical input/verdict/shrink traces. Preserve original generators,
  constraints and predicates; no third-party code is vendored.
- Add `math:sqrt/1`, the missing primitive used by PropEr's nonnegative-integer
  generator, with BEAM-compatible type/domain errors, integer-to-float handling,
  signed zero, dynamic-call and remote-fun regression coverage.
- Verify 156 false quickchecks and 312 retained-counterexample replays per
  engine. Bound shrinking to 100 steps without claiming global minimality.
  Add reproducible integration evidence and strict harness tests.

## Checked binary segment sizes and list operator contracts (2026-10-15)

- Validate binary segment sizes before unit scaling, summing or allocation;
  reject noninteger/negative sizes with badarg and unrepresentable capacities
  with system_limit, including whole-byte descriptor rounding.
- Reject invalid segment units before narrowing their representation. Keep
  valid constant-size checks at compile time and dynamic small-size checks inline.
- Validate list spines for ++ and --, preserving arbitrary right tails for ++.
- Use exact structural equality for -- while retaining the tight immediate-value
  scan. Avoid allocating a comparison work buffer for flat immediate tuples.
- Prefilter short flat tuple subtraction candidates with cached fingerprints;
  confirm every hash match with exact equality and retain the immediate path.
- Propagate construction/operator failures before later expressions, including
  lexical try/catch, and add native/domain regression coverage.
  
## Cowlib date with native PropEr (2026-10-15)

- Validate the original date property and its three-format generator through
  native PropEr: 6,000 passing trials per engine, three seeds repeated twice,
  matching complete input/parsed-date traces and an independent format oracle.
- Verify six deliberately false wrappers reduce to the minimum date components
  and 12 seeded replays distinguish them from the original passing property.
- Share external Cowlib module preparation with the Base64url runner, add date
  harness regressions and record reproducible scope/coverage evidence. Revalidate
  native Base64url properties after sharing preparation. No third-party source
  is vendored and no compiler/runtime/stdlib change is required.

## Cowlib Base64url with native PropEr (2026-10-15)

- Validate both original upstream Base64url properties through real native
  PropEr from main, with independent generation on BEAM/Nera, three seeds
  repeated cumulatively, and 6,000 passing trials per property per engine.
- Compare full input/encoding traces and an independent Base64url oracle;
  verify 12 false controls shrink to the empty binary and 24 seeded replays
  distinguish the false wrappers from the original passing properties.
- Extend the shared integration runner with external scenarios, preserve the
  original property generators/predicates and RFC 7515 assertion, add harness
  regressions and record reproducible evidence. No third-party code is vendored
  and no compiler/runtime/stdlib changes are required.

## Native PropEr generation and shrinking (2026-10-15)

- Exercise real PropEr generators, shrinking and counterexample replay in Nera,
  with three reproducible seeds repeated cumulatively and full traces compared
  against BEAM. Cover bounded integers, lists and binaries, failing properties,
  known reduced examples and adjacent passing cases.
- Provide the original pinned OTP `ordsets` module as an external dependency;
  preserve the explicit generic BEAM preparation step. No third-party source
  is vendored and the native executable runs without BEAM.
- Add `lists:sublist/2` to Nera's Erlang stdlib with direct/dynamic/remote-fun,
  prefix-boundary, improper-list, invalid-argument and long-list regressions
  compared with BEAM. Add strict integration protocol/oracle tests and evidence.
- Keep native Cowlib properties, full PropEr coverage and newer OTP `rand`
  zipped generators outside this milestone.


## Checked receive timeouts and helper safety contracts (2026-10-15)

- Distinguish infinity from finite receive deadlines and validate the Erlang
  timeout domain before mailbox scanning, raising timeout_value for invalid data.
- Propagate timeout failures through generated code and try/catch without
  consuming queued messages or entering receive-wait on an exception.
- Clear a receive deadline when its message is accepted, including generated
  mailbox fast paths. Keep the existing zero-sentinel context representation.
- Declare remaining TCP option/formatting/trace graph readers unsafe with
  explicit live-graph and GC contracts, without changing their runtime behavior.
- Add timeout regressions and preserve receive/polling and TCP timing evidence.

## Validated I/O data and checked process options (2026-10-15)

- Share checked iodata conversion between file writes and TCP sends. Reject
  out-of-range bytes and malformed lists before submitting any output, and
  support nested lists and binary tails consistently.
- Preserve the binary copy path and the direct loop for flat byte lists.
- Parse spawn options into Result, reject improper lists, and validate numeric
  conversions before process creation. Check the u32 fullsweep_after domain in
  both spawn options and process_flag instead of silently truncating values.
- Add regressions and preserve native I/O/spawn performance measurements.

## Typed socket modes and encapsulated atomic arrays (2026-10-15)

- Replace numeric socket active/packet modes with byte-sized enums throughout
  parsing, socket options, worker reads and reactor dispatch.
- Make atomics/counters storage private, remove their redundant size fields,
  and centralize one-based cell access against the actual storage length.
- Derive metadata from storage and preserve direct atomic access and ordering,
  without additional locks or resource lookups.
- Add array-boundary and socket-mode checks and preserve native TCP and
  atomics/counters performance measurements, including contention.

## Checked TCP arguments and bounded initial receive allocation (2026-10-14)

- Reject non-integer and out-of-range TCP ports before network operations.
- Validate nonnegative receive lengths and share exact-read semantics between
  recv/2 and recv/3; recv/2 previously ignored its requested length.
- Bound the initial exact-read reservation to 4 KiB on reactor platforms and
  accumulate blocking reads progressively, avoiding allocation proportional to
  an enormous requested length when the peer closes without sending it.
- Add argument/domain and native TCP regressions and compare native receives
  from one byte to one MiB with alternating before/after measurements.

## Typed, bounded socket handles (2026-10-14)

- Introduce a transparent SocketHandle with a checked positive small-integer
  domain and propagate it through registry, reactor, I/O and TCP messages.
- Bound generations to 28 bits, permanently retire exhausted slots without
  retaining their socket owner, and reject index exhaustion before insertion.
- Preserve the two-state, 16-byte measured slot representation and direct
  lookup. Validate raw terms at the FFI boundary and encode typed handles directly.
- Add generation/domain, owner-release, free-list and native TCP regressions.
  Preserve paired registry/TCP measurements and a shared-owner contention control;
  document the possible listen/close cost and noisy separate-process results.

## Typed atomic resources and complete integer domains (2026-10-14)

- Distinguish ordinary references, atomics and counters before interpreting any
  native resource pointer. Keep two-word references and direct access without
  registry lookups or reference-count updates on the hot path.
- Preserve resource metadata through GC, message and ETS copies, and use stable
  reference identity for ETS keys. Cache atomics signedness in the descriptor.
- Accept the full signed/unsigned 64-bit storage domains and OTP arithmetic
  delta domains, wrap arithmetic modulo 64 bits, and promote results beyond
  small integers. Reject invalid values and options before mutation.
- Add wrong-resource, GC/copy, integer-boundary and no-mutation regressions,
  with paired native 1/2/4/8-thread performance measurements.

## Process identifier block reservations (2026-10-14)

- Reserve disjoint PID ranges of up to 64 per calling thread for multi-worker
  schedulers, reducing contention on the checked global allocator. Preserve
  the direct checked counter for single-worker schedulers.
- Bind each local reserve to a Weak allocator identity without retaining its
  owner or allowing address reuse. Keep final partial ranges within the PID
  domain and never recycle abandoned identifiers or wrap the global counter.
- Add concurrent refill, scheduler identity, owner-lifetime, partial-range and
  direct-path exhaustion regressions. Retain paired 1/2/4/8-thread measurements
  and a compiled Erlang benchmark executing 40,004 spawned processes.

## Project-configured EUnit runner (2026-10-14)

- Add `[test] framework = "eunit"`, modules and source directories to `nera test`.
  Reuse project build configuration and external dependencies, isolate generated
  build artifacts and require framework completion with successful exit.
- Preserve semantic compilation errors under `--no-warnings`, preventing
  undefined local test calls from being accepted as successful tests.
- Cover module selection, successful/failed assertions, exceptions, runtime
  timeout, compilation/configuration errors and unchanged legacy execution.
- Validate Cowlib HTTP functional suites through the public project runner,
  with original BEAM EUnit as reference and all third-party source external.

## Native OTP EUnit dependency and Cowlib validation (2026-10-14)

- Add explicit `project.defer_undefined` runtime-undef mode, retaining strict
  defaults, local-function diagnostics and export checks.
- Compile unmodified external EUnit/gb_trees sources; recognize default EUnit
  autoexport, generate module_info exports/module metadata, and accept ignored
  OTP documentation literals, parenthesized types and literal space characters.
- Add scoped runtime metadata, leaders, normal/low priority, wall-clock timing,
  Unicode/text I/O, and project-owned dictionary/set/proplist/list APIs.
- Stop protected try bodies after failed calls; retain exact numeric types in
  nested equality and rebuilt structural map keys, fixing EUnit group collation.
- Execute original Cowlib HTTP suites on both BEAM and native OTP EUnit:
  cow_http 102/102, cow_http_hd 396/396, with framework failure controls.
  Sources and adapted copies stay external; native PropEr remains out of scope.

## Typed execution status and bounded process identifiers (2026-10-14)

- Replace raw ProcessContext status codes with a repr(u32) ExecutionStatus enum,
  preserving the generated-code word layout and all seven discriminants.
- Introduce a transparent ProcessId with a checked 60-bit payload domain,
  reserving the external-term marker. Encode validated IDs without repeated
  checks and propagate the type through scheduler, timers, sockets and ETS owners.
- Centralize unique PID allocation in a bounded atomic counter. Exhaustion
  leaves the counter saturated; spawn paths report system_limit before publishing
  a new process. Keep owner/initial-PID atomic words behind typed accessors.
- Preserve high PID bits in ETF's existing ID/serial words and reject reserved
  bits on decode. Add domain, ABI, concurrency, exception and roundtrip tests,
  with reproducible measurements of allocation, encoding and process creation.

## Macro arguments containing keyword blocks (2026-10-14)

- Keep commas inside begin/end and nested keyword blocks within one macro
  argument; distinguish anonymous/named functions from fun references.
- Add a minimal PAIR/FORALL regression, lexical block/reference controls and
  direct BEAM/native execution checks.
- Replay all 26 cow_http_hd properties with original FORALL calls through
  Nera's preprocessor: 2,600/2,600 shared instances pass, plus 498 upstream
  assertions. Retain the historical closure envelope as an explicit option.
- Update capability/compatibility evidence without vendoring Cowlib or adding
  native EUnit/PropEr frameworks.

## Cowlib HTTP upstream validation (2026-10-14)

- Validate merged main with all 498 original HTTP/header assertion bodies
  (102 cow_http, 396 cow_http_hd) on BEAM EUnit and external Nera adapters.
- Replay all 26 original header property predicates on 100 reproducible shared
  inputs each: 2,600/2,600 pass on BEAM/PropEr and isolated Nera executions.
- Add a pinned external runner, seven adapter regressions and consolidated
  evidence. No Cowlib source or upstream test bodies are vendored.
- Record the unavailable native EUnit/PropEr frameworks and the macro-argument
  limit for commas inside begin/end blocks; no compiler change in this milestone.

## Exact ETS numeric ordering and unsafe compiled calls (2026-10-14)

- Make ordered ETS key equality agree with its numeric/structural order.
  Compare mixed integer/float values exactly without rounding the integer;
  preserve signed-zero equality and deterministic ordering for raw NaN inputs.
- Avoid BigInt allocation on small-integer comparison paths, and compare
  disjoint large magnitudes without allocating a converted float integer.
- Require unsafe calls through ErlFn, documenting context, argument, GC root,
  reentrancy and code-lifetime obligations at the compiled execution boundary.
- Add precision, ordering-law, ordered_set traversal and compile-fail regressions,
  and retain reproducible before/after comparison and ETS performance evidence.

## Small tuple send performance (2026-10-14)

- Keep complex tuple copying out of the inlined send path, recovering the small
  two-element tuple slowdown observed after the isolation fix on Apple M1.
- Preserve deep-copy ownership, self-send behavior and the standard GC.

## List-generator pattern filtering (2026-10-14)

- Validate comprehension generator patterns before destructuring or evaluating
  filters/body. Nonmatching elements are skipped with the accumulator unchanged.
- Reuse the pattern compiler, preserving generator shadowing and nested-helper
  traversal. Add a minimal binary-literal selector regression, controls for
  tuple shape, repeated variables, maps/binaries/nested generators, and IR
  structural verification.
- Fix the three Cowlib HTTP/2 Content-Length differences: unrelated headers no
  longer enter the content-length comprehension. All 136 cow_http corpus cases
  conform to BEAM (135 exact, one existing pseudo-header semantic comparison).
  No upstream code or tests are copied into the repository.

## Pseudo-header validation contract (2026-10-14)

- Correct the Cowlib `http_merge_request` comparator: map enumeration does not
  guarantee relative pseudo-header order. Compare only the valid leading
  pseudo-header prefix without ordering; retain exact bytes and regular order.
- Add a permutation regression and negative controls for malformed fields,
  duplicates, missing/changed values and misplaced pseudo-header fields.
- Relaunch all 136 cow_http cases: 133 conform semantically, including 132
  exact outcomes; retain raw order differences and the three genuine failures.
  No Nera or Cowlib implementation changes and no upstream source vendored.

## Empty-field trimming in binary split (2026-10-14)

- Honor `trim_all` in `binary:split/3`: remove empty parts after splitting,
  with or without `global`, independently of option order. Existing calls
  without `trim_all` continue to preserve empty parts.
- Add a minimal native regression verified against BEAM, covering consecutive
  separators, empty input and first-match/global splitting.
- Fix Cowlib's `http_request_spaces` case without changing upstream source or
  normalizing differential results.

## Binary tail call boundaries (2026-10-14)

- Materialize deferred binary tails before calling functions with variable
  fallback clauses, BIFs or opaque targets. Forward internal match cursors
  only to local argument positions matched by binary patterns in every clause.
- Preserve binary tails in returned values and badmatch reasons; add a native
  serialization regression and an IR check retaining safe binary-loop reuse.
- Materialize non-byte-aligned tails with their exact bit offset and length;
  keep aligned refcounted windows on the existing zero-copy path. Add a runtime
  regression spanning heap/refcounted sources and partial final bytes.
- Cowlib `cow_http_hd` now matches BEAM on all 63 corpus cases, including four
  malformed Content-Length reasons and three previously failing Range cases.
  No Cowlib source or upstream tests are copied into the repository.

## URI operations and lexical exception protection (2026-10-14)

- Add project-owned `uri_string:parse/1`, `normalize/1`, `recompose/1` and
  `resolve/3`, with binary/list components, URI maps, IPv6, percent quoting,
  dot-segment removal and relative-reference resolution.
- Add 172 reproducible differential URI cases against BEAM, with a generator
  and project-owned inputs; no OTP/Cowlib implementation or tests vendored.
- Record lexical try protection in IR for calls and potentially raising
  operations. Later guards no longer swallow exceptions from earlier calls,
  and intermediate operations in a try defer exceptions to its handler.
- Add a minimal exception-before-guard regression and IR scope tests.
- Reject missing keys during map pattern matching instead of raising badkey;
  add case/function/nested-pattern and badmatch regressions.
- Execute all 199 Cowlib HTTP cases: native headers 56/63, HTTP 131/136;
  BEAM 199/199, core 122/122 and nine direct cow_link URI assertions pass.
  Record the twelve remaining execution mismatches.
- Build upstream BEAM modules with an explicit all target and verify outputs
  before differential execution; add two harness prerequisite regressions.


## Fused tuple message isolation (2026-10-14)

- Deep-copy complex children when a fused tuple send writes directly to another
  process's heap, so sender exit or garbage collection cannot invalidate them.
- Preserve shared children, receiver-owned binary descriptors, self-send behavior
  and the send expression's return value. The GC and fragment path are unchanged.
- Add a regression for ownership after sender destruction and receiver collection,
  plus a BEAM-compatible Erlang test for queued messages after sender exit.

## Key-based list extraction (2026-10-13)

- Implement `lists:keytake/3` in the project-owned Erlang stdlib, with first
  match removal, numeric equality and stable order of remaining elements.
- Skip non-tuples and short tuples using a guard; reject invalid positions
  with `function_clause` and preserve improper tails after a successful match.
- Add BEAM/native regressions including dynamic calls, function references
  and a long prefix with a tail-recursive traversal.
- Rerun cow_http_hd then cow_http: all 199 BEAM expectations pass; native
  builds advance to four missing uri_string functions. Core remains 122/122.

## Typed boxed object subtypes (2026-10-13)

- Require an explicit BoxedSubtype enum when constructing runtime and compiler
  headers. Fallible raw-tag conversion rejects unknown values without masking.
- Preserve all existing tag values and object layouts. Keep raw header reads
  unchanged and resize headers without decoding or changing their subtype.
- Cover the tag ABI, invalid tags, arity limits, binary resizing and constructor
  compilation contracts; document focused release performance comparisons.

## Base64 default arities (2026-10-13)

- Add `base64:encode/1` and `base64:decode/1` using the standard alphabet and
  default padding through the existing Rust-backed arity-two implementation.
- Add BEAM/native regression coverage for RFC vectors, flat byte lists,
  whitespace, malformed inputs, dynamic calls and function references.
- Rerun cow_http_hd then cow_http: Base64 calls now resolve, but all 199 native
  cases remain blocked by lists:keytake/3 and four uri_string functions.
  BEAM passes all 199 expectations and the core remains 122/122.

## Process state encapsulation and term-pointer alignment (2026-10-13)

- Make lifecycle status and wait cause private, with read-only accessors. Public
  process guards no longer expose mutable dereferencing or whole-process
  replacement; full mutable guards are confined to runtime execution scopes.
- Replace Rust callback status writes with finish(), preserving worker publication,
  I/O wake CAS ownership, lock scopes and the generated-code context ABI.
- Check cons/boxed pointer alignment in public constructors in release as well
  as debug, and offer fallible try_cons/try_boxed encoders. Encoding an aligned
  address does not establish live storage or ownership.
- Keep allocation, GC and copying paths on internal unsafe aligned encoders,
  retaining their existing release encoding cost. Add compilation/state/alignment
  regressions and record targeted before/after performance measurements.

## Avoid redundant process garbage collections (2026-10-13)

- Give large live promotions headroom before the next major GC, and avoid
  repeated idle full sweeps of an unchanged live graph. Changed pointer roots,
  new promotions and allocation/heap-limit pressure still allow reclamation.
- Select at most one collection at each receive-wait boundary. Preserve
  explicit full collection and hibernation behavior.
- Add heap, process and single-scheduler regressions plus reproducible
  before/after latency measurements. Collection itself remains synchronous.

## Incremental Rust Base64 list decoding (2026-10-13)

- Route list inputs of `base64:decode/2` to Rust and remove the production
  Erlang decoding algorithm. Inspect at most 8,192 cells per invocation and
  charge one reduction per eight cells, including whitespace and invalid input.
- Root only the remaining list across suspension and GC; retain partial
  quartets and adopt the completed output without a full-size final copy.
- Match BEAM's list validation and error order, correcting former differences
  for malformed lists, floating-point elements and out-of-range integers.
  Preserve the frozen Erlang benchmark reference separately.
- Add direct BEAM comparisons, GC/resume and single-scheduler progress tests.
  GC and allocation remain synchronous; this change is not a latency bound
  and does not alter GC policy or collection mechanics.


## Process-entry guards and EXIT memory contract (2026-10-13)

- Tie process locks to their owning entry through ProcessGuard. Publish
  transitions and drain the inbox through that guard, preserving mutex scopes,
  wake CAS operations and nonblocking reentrant try_lock calls.
- Restrict raw EXIT traversal to the runtime with an explicit unsafe contract
  for current, initialized, owned terms and the lifetime of returned reasons.
  Preserve mailbox traversal, generated-code ABI and release checks.
- Add compilation regressions, guard ownership and collected EXIT-reason tests;
  record targeted performance measurements in the baseline report.

## Incremental Rust Base64 decoding (2026-10-13)

- Decode binary inputs natively in bounded, budgeted steps, including whitespace
  and malformed input. Preserve partial quartets and padding across suspension.
- Materialize native errors after releasing the input borrow; keep exception
  reasons intact on resume. No malformed-binary fallback or second full scan.
- Compare binary values and error class/reason with BEAM, retain the frozen
  Nera corpus for existing list semantics, and test one-scheduler fairness for
  large data, whitespace-only inputs and late errors. List decoding is unchanged.

## Cooperative native binary work (2026-10-13)

- Share native BIF budgeting, suspension, rooted input resumption and output
  ownership across byte-oriented operations; migrate Base64 encoding to it.
- Bound each step by the remaining reductions as well as the operation's maximum
  chunk, including exhausted budgets and boundaries inside an encoding group.
- Add a reproducible one-scheduler ping/pong latency benchmark for idle, repeated
  near-threshold encodings and large binaries. This is not a hard latency bound.

## Scheduler fairness and Base64 reductions (2026-10-13)

- Charge native Base64 encoding one reduction per 32 input bytes, with a minimum
  of one per call, including calls below the 48 KiB suspension threshold.
- Poll the global run queue after at most 16 dispatches even when local work
  remains, and drain at most 64 incoming entries before attempting execution.
  A yielding local process can no longer indefinitely exclude global work.
- Add single-worker progress regressions for repeated small encodings, large
  resumable encodings and global queue arrivals, plus a bounded-inbox test.
- Add `NERA_SCHEDULERS=1..255` for reproducible runtime scheduling and verify
  compiled Erlang progress against BEAM with one scheduler.

## Production Rust Base64 encoding (2026-10-13)

- Route `base64:encode/2` through a native Rust encoder while retaining Erlang
  option and flat-byte-list validation. Decoding remains unchanged.
- Process large inputs in 48 KiB blocks, yielding between blocks; root the input across GC and
  transfer the completed buffer into the result without a full-size copy.
  Check output-size overflow and report reservation failure as `system_limit`.
- Add BEAM comparisons, large/subbinary and dynamic-call regressions, and runtime
  tests for suspension, GC, cancellation cleanup and output-buffer adoption.
- Restore the prototype from PR #61 onto main's integration path and freeze its
  Erlang baseline so historical comparisons remain reproducible.

## Recursive bit matching (2026-10-13)

- Preserve the intra-byte offset when extracting integers from a reused binary
  match context. Recursive one-bit traversal previously reread bits from the
  beginning of the current byte. Keep logical sizes and context advances
  unchanged, with no binary copying or additional runtime allocation.
- Add a BEAM/native regression covering all eight starting offsets, byte
  boundaries, signed and little-endian extraction, terminal and recursive
  readers, and a large refcounted binary. Reproduction and comparison evidence:
  `docs/baselines/2026-10-13-bit-offset/`.

## Binary match-context allocation (2026-10-13)

- Preserve the current inline heap region when a binary match reuses an existing
  context or rejects a non-binary input. Previously every such slow-path call
  reserved another region (up to 4 KiB), inflating allocation and GC work in
  recursive binary consumers, including the Erlang Base64 encoder.
- Keep refilling after a fresh match-context allocation on the exhausted-region
  path. Add allocation-invariant tests and a compiled Erlang regression that
  interleaves binary iteration, tuple/list allocation, GC pressure and messaging.
- Record before/after allocation attribution and native Erlang benchmarks in
  `docs/baselines/2026-10-13-match-context-allocation/`.

## Hibernate retained roots and GC validity contracts (2026-10-13)

- Preserve queued messages and process dictionary keys/values during hibernation,
  including shared graphs, reference-counted binaries and borrowed ETS storage.
  Retain the direct heap reset for empty or immediate-only retained state.
- Resume hibernating processes when a message is already queued, and protect
  pending hibernate arguments before a moving collection can invalidate them.
- Require explicit unsafe contracts for raw-root collection and runtime execution
  APIs; document ownership, current pointers and exclusive access. Generated-code
  ABI remains unchanged.

## Mailbox tombstone and map pair contracts (2026-10-13)

- Reject tombstone sends and double removals before mailbox mutation in release
  as well as debug. Restrict GC root scattering to the runtime with an explicit
  unsafe validity contract, preserving its release cost and the mailbox layout.
- Require MapPairs for map allocation: typed entry arrays establish pairing
  directly, while flat buffers form a checked borrowed view without copying or
  allocation. Preserve the map payload layout and generated-code ABI.
- Migrate runtime consumers and build typed entries at the map-allocation FFI
  boundary. Add release rejection/state tests, compile-fail API checks and
  pointer/layout/GC retention tests for map views.

## Checked mailbox access and EXIT scan indices (2026-10-13)

- Check logical mailbox indices in release before narrowing or reading raw
  storage, preserving the slot-based API including interior tombstones.
- Scan stable physical mailbox slots when processing EXIT signals so head
  trimming cannot skip consecutive signals or read beyond initialized storage.
  Preserve FIFO handling, the generated receive ABI and allocation behavior.
- Add release regressions for invalid indices, empty/wrapped mailboxes,
  consecutive normal/kill signals, interior tombstones and trapping processes.

## Transferable fragment heap contracts (2026-10-13)

- Restrict heap adoption to internal allocation-only FragmentHeap storage, which
  cannot collect, promote objects or register borrowed external owners. Remove
  the public general-heap adoption API and its debug-only generation assumption.
- Use the restricted storage for message fragments, remote process-info snapshots,
  EXIT/DOWN signals and the legacy TCP reader, preserving storage transfer without
  another copy or Arc clone.
- Add adoption ownership tests, compile-fail API checks and a native snapshot
  regression that reads copied messages/dictionary graphs after source exit.

## Iolist byte size (2026-10-13)

- Implement auto-imported `erlang:iolist_size/1`, including dynamic calls and
  function references. Count binary metadata without copying payloads and
  traverse nested lists iteratively, with `badarg` for invalid iodata and
  checked size accumulation.
- Add BEAM/native regressions for binary tails, unaligned binary views, deeply
  nested lists and invalid terms; runtime tests cover shared payloads and the
  checked `system_limit` path.
- Rerun cow_http_hd then cow_http with unchanged external Cowlib sources:
  all 199 BEAM cases pass; Nera advances to missing Base64 arity-one functions,
  lists:keytake/3 and uri_string functions. Core corpus remains 122/122.

## Arbitrary-precision integer literals (2026-10-12)

- Accept decimal and base-N integer literals outside i64 without truncation,
  including negative values, patterns, guards, macros and inactive sections.
- Carry exact constants through AST/IR and materialize them from immutable
  object data using the bigint runtime; update formatting and source analysis.
- Correct boxed-integer binary construction, preserving truncation, byte order
  and partial-byte segments. Add native and lexer regressions against BEAM.
- Rerun cow_http_hd then cow_http: both advance to an undefined iolist_size/1
  dependency; the validated core corpus remains 122/122.

## Message fragment and binary size contracts (2026-10-12)

- Encapsulate heap fragment roots, inline tuple bounds, immediate terms and
  owned binary windows so safe message constructors cannot publish invalid ranges.
- Add borrowed term-to-fragment conversion without copying shared binary content.
- Reject oversized boxed-header arities and binary allocation sizes before heap
  mutation, retaining explicit bit-length encoding and padded word alignment.

## Mailbox growth capacity contract (2026-10-12)

- Reject overflowing mailbox capacity rounding and message-count increments
  in release builds before allocating a replacement ring buffer.
- Preserve queued messages, tombstones and active receive scans after a rejected
  growth request. Keep the checks on the resize path.

## Ordinary escaped character literals (2026-10-12)

- Accept ordinary escaped Erlang characters such as `$\#`, preserving named
  and octal escape values. Reserved incomplete hexadecimal/control escapes
  remain lexer errors.
- Add a minimal native regression and lexer tests for punctuation, letters,
  non-octal digits, Unicode, exact spans and incomplete escapes.

## Cowlib HTTP validation baseline (2026-10-12)

- Add opt-in differential corpora for `cow_http` (136 cases covering all public
  functions) and an initial `cow_http_hd` subset (63 cases, 12 public functions).
- Build complete external HTTP dependency closures and record exact blocked
  outcomes: BEAM satisfies all expectations; Nera rejects `$\#` in `cow_http`.
- Keep the validated 122-case core as the default CI workload, and record the
  successful Linux Base64url property gate from PR #48.

## Borrowed term copying and direct bigint storage (2026-10-12)

- Expose heap-bound term copying through `BorrowedTerm::copy_to_heap` and require
  explicit source validity guarantees for raw `deep_copy_term` calls.
- Retain hibernate arguments in owned fragments before discarding the source heap.
- Copy requested remote process-info term graphs under the source lock and
  transfer their storage to the caller without a second deep copy.
- Store bigint words directly from little-endian byte chunks, removing the
  intermediate limb vector while retaining zero padding and sign handling.

## Owned ETS word reservations (2026-10-12)

- Keep each ETS word pointer, reserved length and mapping owner together in a
  non-cloneable `EtsAllocation` with private fields.
- Consume allocations directly when constructing compact ETS and persistent-term
  heaps, removing the unsafe owner/pointer pairing contract without extra
  mappings, allocations or reference-count operations.

## Cowlib property CI and merged-main validation (2026-10-12)

- Require the existing upstream Base64url property replay in Linux CI, including
  cumulative execution, isolated inputs and four false-property controls.
- Pin rebar3 and PropEr preparation; preserve reports, inputs and diagnostic
  logs on failure, with all upstream code kept outside the repository.
- Consolidate the merged-main validation and distinguish the observed Linux
  corpus pass from the new property gate awaiting its first remote run.

## Bound binary matching (2026-10-12)

- Fix sized binary extraction when a recursive caller supplies an advanced
  match context: resolve the underlying binary and its current offset before
  comparing a bound variable such as `B = binary:copy(<<N>>, N)`.
- Materialize deferred binary tails for bound-variable equality checks,
  preserving their definitions for sibling match clauses.
- Add a minimal two-frame regression and nearby cases for empty/large inputs,
  nested and alternative patterns, exact types and expected `badmatch` reasons.

## Retain promoted binary storage during minor GC (2026-10-12)

- Fix premature freeing of reference-counted binary storage behind old
  match contexts and nested containers. Minor GC does not traverse those
  containers, so retain promoted backing stores until a major GC traces the
  whole heap. Unreachable young binary storage is still released immediately.
- Add a minimal Rust ownership regression that fails before the fix, plus
  a nested-container test covering young reclamation and major collection.
- Both upstream Base64url properties now pass all 1,563 inputs on BEAM and
  Nera, in cumulative and isolated execution, with exact encoding agreement.
  All 122 Cowlib differential cases also pass. No upstream source is vendored.

## Cowlib Base64url upstream property replay (2026-10-12)

- Add reproducible replay of both original Base64url round-trip properties
  using 1,563 deterministic binaries, plus the original RFC 7515 test.
  BEAM uses real PropEr; Nera executes unchanged predicates through an
  external macro adapter. No upstream code is vendored.
- Compare encoded bytes against an independent Base64 oracle and keep
  cumulative and isolated native execution results separate. A cumulative
  runtime failure remains a failed validation, regardless of isolated passes.
- Add harness regressions and independent false-property controls for both
  engines. Document the newly exposed cumulative binary-extraction blocker.

## Consolidated Cowlib corpus and CI (2026-10-12)

- Rebuild merged main `06ef709` and pass all 122 differential cases together:
  cow_qs 29/29, cow_cookie 34/34, cow_date 26/26, cow_base64url 33/33.
- Add the full corpus to Linux CI against OTP 29.0.5, with external pinned
  sources, failure propagation and retained reports/logs. Remote execution
  remains pending; the recorded run is macOS arm64.
- Consolidate evidence and compatibility documentation without changing the
  corpus or its Set-Cookie comparison contract. Upstream EUnit/PropEr suites
  were not rerun and their existing limitations remain explicit.

## Base64 options APIs (2026-10-12)

- Implement `base64:encode/2` and `base64:decode/2` in the project-owned
  Erlang stdlib, with standard/URL-safe alphabets and optional padding.
- Accept binaries and flat byte lists; decoding ignores space, tab, CR and LF
  and accepts nonzero unused padding bits as BEAM does.
- Add BEAM/native regressions for vectors, every prefix length from 0 to 256,
  all byte values, long input, dynamic calls and malformed-input error reasons.
  Validate decoded symbols explicitly before binary construction.
- `cow_base64url`: all 33 differential cases match BEAM, including five errors.
  No OTP or Cowlib implementation is copied into the repository.

## Cowlib integration and upstream cookie/date validation (2026-10-12)

- Integrate the reviewed Cowlib support chain with current main, preserving
  main's bigint and overflow fixes.
- Add an external adapter for all 54 cookie and 7 date functional tests,
  plus original BEAM EUnit and the date PropEr property (1,000 trials).
- Record the distinction between old main's compilation blockers and the
  integration candidate: native 53/54 cookie assertions and 7/7 date assertions.
  The remaining cookie assertion fails on attribute ordering; native PropEr
  is unvalidated. No upstream test assertions are rewritten or vendored.

## Cowlib Set-Cookie validation contract (2026-10-12)

- Correct a false positive in the differential harness: `cookie_set_build`
  compares complete attribute bytes independently of order, which OTP map
  iteration does not guarantee. Other cases keep their existing contract.
- Preserve raw outputs and report byte equality separately; reject duplicate
  attributes and regressions in cookie bytes, attributes, values or errors.
- Add eight harness regressions (27 tests pass). All 34 cookie corpus cases
  now pass against BEAM. No runtime or upstream Cowlib code is changed.

## UTC date/time APIs (2026-10-12)

- Add native `erlang:universaltime/0` and the Erlang stdlib wrapper
  `calendar:universal_time/0`, including remote funs and dynamic calls.
  Reentrant UTC conversion is independent of the process timezone.
- Add regressions for clock bracketing, non-UTC timezones, epoch/day/year
  boundaries, leap day, 2038 and subsecond flooring.
- Cowlib now executes all cookie cases: 33/34 match BEAM, including two new
  positive Max-Age checks. One strict Set-Cookie attribute-order mismatch
  remains. `cow_date` stays at 26/26. No upstream source is copied.

## Deterministic Gregorian calendar functions (2026-10-12)

- Add project-owned Erlang stdlib implementations of `day_of_the_week/1`,
  `datetime_to_gregorian_seconds/1` and `gregorian_seconds_to_datetime/1`.
  Arithmetic uses Gregorian 400-year cycles and mathematical floor division
  to support year zero, negative years/seconds and arbitrary-size integers.
- Compare a complete 146,097-day cycle with an independent BEAM checksum,
  plus leap-century boundaries, round trips, argument errors and dynamic calls.
  No OTP or Cowlib source code is copied into the repository.

## Unicode string trimming (2026-10-12)

- Add `string:trim/3` as a native stdlib BIF with leading, trailing and both
  directions, custom grapheme sets and Unicode 17 segmentation through pinned
  `unicode-segmentation` 1.13.3. No OTP or Cowlib code is copied.
- Add BEAM/native regressions for UTF-8, codepoint lists, combining marks,
  CRLF, mixed chardata, argument errors, dynamic calls and long inputs.
- List/mixed chardata may be normalized to flat codepoints. Invalid UTF-8
  is rejected eagerly, which differs from some OTP optimized paths.
- Cowlib rerun: cow_qs 29/29; cow_cookie BEAM 32/32, with all native cases
  still blocked by five missing calendar/time APIs.

## Binary search helpers (2026-10-12)

- Add runtime BIFs `binary:last/1` and `binary:match/2`, including dynamic
  calls and remote funs. Matching accepts a binary or a proper nonempty list
  of nonempty binaries and chooses the longest match at the earliest offset.
- Reject invalid types, empty patterns and improper pattern lists with
  `badarg`, including invalid entries after an earlier successful match.
  Compiled patterns and `binary:compile_pattern/1` remain unsupported.
- Add Rust unit tests and a BEAM/native regression for byte values,
  matching precedence, sub-binaries and argument errors.

## Octal character literals (2026-10-12)

- Recognize one to three octal digits in character literals, including
  `$\013` and `$\014` used by Cowlib. Preserve values through `$\777` (511)
  and leave subsequent digits for the next token, matching BEAM.
- Add lexer value/span regressions and a BEAM/native fixture covering
  expressions, binaries and guards.

## Cowlib query-string upstream validation (2026-10-12)

- Run all 72 cow_qs upstream functional tests: real EUnit on BEAM and original
  test closures through an external adapter in Nera, both passing.
- Preserve pinned sources outside the repository, check generator counts and
  completion markers, and document the exclusion of Horse performance tests.
  Native EUnit framework compatibility remains outside this verdict.

## Case-clause exception reasons (2026-10-12)

- Preserve the unmatched value in `{case_clause, Value}`, matching BEAM.
- Add a native regression for integer, binary and nested tuple values.
  All 29 Cowlib query-string cases now pass, including malformed hex escapes.

## lists:join/2 and Cowlib query strings (2026-10-12)

- Implement `lists:join/2` in the Erlang stdlib with tail recursion, preserving
  separator terms and BEAM's `function_clause` errors for improper lists.
- Add regressions for direct/dynamic calls, remote funs, nested separators,
  invalid input and 100,000-element lists, validated on BEAM and Nera.
- Cowlib `cow_qs` now compiles unchanged: 27/29 differential cases pass. Two
  malformed-escape cases reveal a separate `case_clause` reason-shape mismatch.

## Multiplication overflow (2026-10-11)

- Detect overflow before publishing a generated small-integer product. Products
  outside the signed 61-bit domain use the existing bigint fallback instead of
  returning a truncated immediate.
- Combine machine overflow and immediate-domain validation by multiplying one
  decoded operand with the other operand scaled by the tag width.

## Thoas full upstream revalidation (2026-10-11)

- Rebuild merged main and rerun all 338 ExUnit/StreamData tests without exclusions:
  BEAM passes 338; Nera through ETF passes 337, with only the documented memory
  observation limitation. All six properties and 318 JSONTestSuite cases pass.
- Revalidate native assertion bodies (36), differential cases (80) and direct
  memory scenarios (4) on the same build. Consolidate current scope and evidence,
  distinguishing historical blockers and successful PR 27 CI from this local run.

## Left-shift overflow (2026-10-11)

- Avoid truncating overflowing `bsl` constants during folding; retain runtime
  evaluation when the mathematical result does not fit an `i64` literal.
- Check generated small-integer shifts before publishing a tagged result,
  detecting both discarded bits and values outside the immediate domain.
  Overflow falls back to arbitrary-precision arithmetic.

## Bigint conversion and heap capacity contracts (2026-10-11)

- Expose borrow-checked bigint conversions on `BorrowedTerm`; require explicit
  lifetime and layout guarantees for raw conversions and their numeric callers.
- Reject overflowing young-generation reservations and GC allocation layouts in
  release builds, preserving the existing allocations after a rejected request.
- Keep allocation growth on a cold path and prevent adaptive GC thresholds and
  configured heap limits from wrapping.

## Bigint conversion buffer (2026-10-11)

- Fill the byte buffer directly from heap limbs in `term_to_bigint`, removing
  an intermediate limb allocation and traversal while retaining explicit
  little-endian conversion.

## Thoas native assertion corrections (2026-10-11)

- Construct default binary string segments from codepoints truncated to 8 bits,
  matching BEAM for non-ASCII literals while preserving explicit UTF-8 encoding.
- Resolve nested dynamic calls before continuing the caller, even inside an
  active tail-call loop. Keep tail dispatch iterative to preserve bounded stack use.
- Add Rust and Erlang regressions, including exceptions and 100,000 tail calls.
- All 36 Thoas assertion bodies pass directly in Nera through the external
  adapter. Remove the ten failure exemptions and require strict passing in CI.
  Native EUnit framework compatibility remains unvalidated.

## Thoas regression gates (2026-10-11)

- Require direct memory-sharing and real OTP header/assertion probes in Linux CI.
- Protect the 26 passing native Thoas assertion bodies. Run the ten known
  failures too, requiring their exact error signatures; regressions and
  unexpected successes fail the baseline check.
- Add six fail-closed harness tests and preserve native validation reports/logs
  as CI artifacts. Full native EUnit compatibility is still not established.

## Nested callee closure capture (2026-10-11)

- Include the callee expression when collecting free variables for closures.
  This fixes variables such as `Expected` used by an immediately invoked
  anonymous function inside an EUnit generator.
- Add a lowering regression and a native regression checking separate captures
  across two comprehension iterations.
- Add an external adapter to execute the pinned Thoas assertion bodies directly
  in Nera and compare with the original EUnit suite on BEAM. The upstream
  checkout stays unchanged and no upstream implementation is vendored.

## Explicit function imports (2026-10-11)

- Support `-import(Module, [Name/Arity])` for ordinary and tail calls, with
  explicit imports taking precedence over automatically imported BIFs.
- Reject duplicate imports, conflicts with local definitions, imported fun
  references, and non-Erlang imported functions in guards.
- Parse `true()`, `false()` and quoted atom calls as static calls, as needed by
  Thoas. Add Rust and Erlang regressions and a direct Thoas import probe.
- Native EUnit still stops on a nested closure capture (`Expected`); import
  support alone does not establish complete Thoas compatibility.

## Macro argument stringification (2026-10-11)

- Support `??Parameter` in function-like macros without evaluating or expanding
  the argument. Preserve caller text through nested headers and quote literals
  with normalized token spacing, including binary arguments containing commas.
- Add Rust, Erlang and real OTP assertion regressions checked against BEAM.
- Keep reserved atoms quoted during formatting (for example `'case'`), using
  the same quoting rule as macro stringification.
- Thoas tests now pass preprocessing; direct compilation is still blocked by
  unsupported `-import` calls. This does not establish native EUnit support.

## Nested OTP includes and overloaded macros (2026-10-11)

- Preserve the application resolver through nested includes, so EUnit's header
  can resolve `stdlib/include/assert.hrl`.
- Keep macro definitions by name and arity; `-undef` removes every overload.
- Add isolated preprocessor regressions, an Erlang macro regression and an OTP
  header smoke test. Direct Thoas EUnit compilation now reaches the unsupported
  `??Expression` stringification syntax; native EUnit is not yet validated.

## Binary sharing and Thoas memory validation (2026-10-11)

- Implement `binary:referenced_byte_size/1` for binaries and bitstrings, including
  direct calls, remote funs and dynamic application; invalid arguments raise `badarg`.
- Preserve the backing allocation in `binary:part/3` for refc slices larger than
  64 bytes, including nested slices. Small slices and `binary:copy/1` detach.
- Add GC lifetime and Erlang regressions, plus a pinned, in-process BEAM/Nera
  Thoas memory probe without vendoring upstream sources.

## Short float formatting fix (2026-10-11)

- Match BEAM's `float_to_binary/2` `[short]` spelling, including scientific
  notation, ties-to-even shortest digits, the `2^53` boundary and negative zero.
- Add minimal Rust/FFI and Erlang regressions. Revalidate Thoas encoding and its
  float roundtrip property against BEAM without vendoring upstream code.

## Integer formatting padding fix (2026-10-11)

- Apply integer field width, radix and padding in `io_lib:format/2`, fixing
  missing zeros in Thoas date and datetime encoding.
- Add Rust and Erlang regressions; all 36 upstream Thoas EUnit assertions now
  pass against BEAM and native Thoas. See [validation evidence](tests/integration/thoas/README.md#date-padding-correction--2026-10-11)
  for scope and remaining compatibility blockers.

## ETS errors and integer domain (2026-10-11)

- Reject invalid or unsupported `select_delete` specifications before mutation;
  distinguish an empty selection from an explicit match-all specification.
  Supported patterns remain wildcard tuples with distinct variables and one
  comparison guard; more complex specifications raise `badarg`.
- Promote ETS counters beyond the signed 61-bit immediate range to arbitrary
  precision integers, retaining the in-place small-counter path and atomic batches.
- Promote wide binary integers, system timestamps and atomic counter reads
  instead of truncating them; use an unsigned range check for unsigned binary
  integers in generated code.
- Validate counter positions and proper lists; preserve list-shaped results even
  for a single operation. Reject out-of-domain `ErlTerm::small_int` construction
  in release as well as debug, and provide `try_small_int` for fallible encoding.

## Heap allocation and ownership contracts (2026-10-11)

- Check compact ETS heap capacity in release builds, rejecting oversized requests
  before advancing the cursor, including requests that would overflow addition.
- Encapsulate process heap backing owners and centralize binary registration with
  virtual heap accounting, without adding allocations or reference-count changes.

## Pending TCP Accept Closure (2026-10-11)

- Wake every process awaiting `gen_tcp:accept/1` with `{error, closed}` when
  its listener closes, including accept registration races with closure.

## Concurrent TCP Accept Repair (2026-10-11)

- Preserve all processes waiting in `gen_tcp:accept/1` on a shared listener;
  registering another accept no longer strands an earlier process in I/O wait.
- Queue acceptors in arrival order and promote surviving requests after cancellation.
- Add Rust and Erlang regressions plus an opt-in cancellation scaling benchmark.

## ETS counter batch validation (2026-10-11)

- Validate all counter targets before applying a batch: an out-of-range position
  or non-integer field no longer leaves earlier updates applied on failure.
- Preserve the single-counter fast path, with no extra allocation or copying.

## Refc Binary Hash Fix & Arc Lifecycle Hardening (2026-04-12)

### Bug Fixes
- **Fix wrong hash for refc binaries**: `erlang:phash2` hashed the bytes of
  the `Vec` struct instead of the actual binary data for off-heap (refc)
  binaries. Caused by casting `*const Vec<u8>` directly to `*const u8`
  instead of dereferencing through the Vec first. Affects ETS lookups and
  maps with large binary keys.

### Safety Hardening
- Add `debug_assert!` in `clone_arc_from_raw()` verifying the Arc's strong
  count is ≥ 1 — catches use-after-free in debug/test builds.
- Restrict `clone_arc_from_raw()` visibility from `pub` to `pub(crate)`.
- Document the ownership invariant on `ProcessHeap::refc_binaries`.

### Tests
- New Rust unit test: `phash2_refc_binary_matches_heap_binary` — verifies
  same-content heap and refc binaries produce identical hashes.
- New e2e test: `phash2_refc_binary.erl` — end-to-end hash consistency.

## Full Tail Call Optimization (2026-04-12)

### Features
- **Complete TCO for all call targets**: Tail calls now avoid stack growth for
  all dispatch types, not just self-recursion and local calls:
  - **Cross-module**: `return_call` via Cranelift for co-compiled modules
    (including intra-module qualified calls like `maps:map(...)` from `maps.erl`)
  - **Dynamic apply**: `M:F(Args)` where M/F are runtime variables — trampoline
    dispatches from `run_slice` via `STATUS_TAIL_CALL` (6) + ProcessContext fields
  - **Closure calls**: `Fun(Args)` in tail position — same trampoline mechanism
  - **Unknown remote calls**: Dispatched via `nera_rt_apply` trampoline
- IR lowering now emits `TailCall` for all call targets in tail position
  (not just `CallTarget::Local`), with a `try_exception_targets` guard to
  prevent TCO inside try/catch bodies
- Unresolved-call validation now scans `TailCall` terminators too

### Tests
- 5 new e2e tests: `tco_cross_module` (100k mutual bounces), `tco_dynamic_apply`
  (100k dynamic M:F dispatch), `tco_closure_tail` (100k closure calls),
  `tco_trampoline_exception` (exception propagation through trampoline)
- **Total**: 1612 Rust unit tests + 280 end-to-end tests

## Monotonic Timers & Warning Fixes (2026-04-12)

### Bug Fixes
- **Monotonic timer deadlines**: Internal timer deadlines (`receive...after`,
  timer wheel, scheduler timeout checks) now use `std::time::Instant` (monotonic
  clock) instead of `SystemTime` (wall-clock). This makes timeouts immune to
  NTP step corrections, DST changes, and manual clock adjustments. The fix is
  confined to `nera-runtime` — no codegen changes needed.

### Maintenance
- Fix unused variable warning in IR lowering (`_operand` in `UnaryOp`).
- Fix unused import warning in IR warning tests (`HashSet`).
- Fix unused assignment warning in codegen (`needs_exception_check`).

## Unused Record Warning (2026-04-02)

### Features
- **`unused_record` warning**: Records defined via `-record(name, {...})` but
  never referenced anywhere in the module now produce a warning, matching OTP's
  `{unused_record, T}` diagnostic. All record usage sites are tracked: create,
  update, field access, index, and pattern matching.

### Tests
- 7 new tests: create (no warning), unused (warning), pattern (no warning),
  update (no warning), access (no warning), index (no warning), multiple
  records with one unused.
- **Total**: 1186 Rust unit tests + 240 end-to-end tests (1426 total)

## Exported Variables Warning (2026-04-02)

### Features
- **`exported_var` warning**: Variables bound in every branch of a `case`, `if`,
  `receive`, or `try` expression and then referenced after the construct now
  produce a warning, matching OTP's `{exported_var, V, {What, Where}}` diagnostic.
  While technically valid, exported variables are fragile — adding a branch that
  forgets to bind the variable causes a runtime crash. Underscore-prefixed
  variables are suppressed. Variables already in scope before the construct are
  not flagged.

### Tests
- 8 new tests: case export, not used (no warning), if export, receive export,
  underscore prefix (no warning), already in scope (no warning), nested in fun,
  try export.
- **Total**: 1179 Rust unit tests + 240 end-to-end tests (1419 total)

## Illegal Map Construction Error (2026-04-01)

### Features
- **`illegal_map_construction` error**: Using `:=` in map construction
  (`#{k := v}`) now produces an error, matching OTP's
  `illegal_map_construction` diagnostic. Map updates (`M#{k := v}`) remain
  valid.

### Tests
- 5 new tests: valid construction, illegal `:=`, update with `:=` (valid),
  mixed fields, nested map construction.
- **Total**: 1171 Rust unit tests + 240 end-to-end tests (1411 total)

## Record Redefinition & Duplicate Field Errors (2026-04-01)

### Features
- **`redefine_record` error**: Defining the same record name twice via separate
  `-record(...)` attributes now produces an error at the second definition,
  matching OTP's `{redefine_record, T}` diagnostic.
- **`redefine_field` error**: Duplicate field names within a single record
  definition now produce an error at the duplicate field, matching OTP's
  `{redefine_field, T, F}` diagnostic.

### Tests
- 6 new tests: single definition (no error), duplicate record name, different
  names (no error), duplicate field, unique fields (no error), combined
  duplicate record + duplicate field.
- **Total**: 1172 Rust unit tests + 240 end-to-end tests (1412 total)

## Underscore Variable Reuse Warning (2026-04-01)

### Features
- **`match_underscore_var` warning**: Warns when a `_`-prefixed variable (e.g.
  `_X`) appears in a pattern position but is already bound in scope. This matches
  OTP's `{match_underscore_var, V}` diagnostic. The programmer likely meant bare
  `_` (don't care) rather than an equality check against the existing value.
  Covers function head parameters, case/receive/try clause patterns, body-level
  match expressions, and list comprehension generator patterns. Fun clauses
  correctly start a fresh scope and do not trigger false warnings.

### Tests
- 9 new match_underscore_var tests: reuse in case clause, bound once (no warning),
  different clauses (no warning), body match reuse, fun clause (no warning),
  bare wildcard (no warning), non-underscore reuse (no warning), reuse across
  function head params, and reuse in list comprehension generator.
- **Total**: 1122 Rust unit tests + 240 end-to-end tests (1362 total)

## Behaviour Callback Validation (2026-04-01)

### Features
- **Behaviour callback validation**: Modules declaring `-behaviour(gen_server).`
  (or `-behavior(...)`) are now checked for required callback functions. Missing
  callbacks emit `missing_behaviour_callback` warnings at the `-behaviour`
  attribute span, matching OTP's `{undefined_behaviour_func, ...}` diagnostic.
  Supported behaviours: `gen_server` (`init/1`, `handle_call/3`, `handle_cast/2`),
  `gen_statem` (`init/1`, `callback_mode/0`), `supervisor` (`init/1`),
  `application` (`start/2`, `stop/1`), and `gen_event` (`init/1`, `handle_event/2`).
  Only strictly required callbacks are checked — optional ones like `terminate/2`
  and `handle_info/2` do not trigger warnings. Unknown (user-defined) behaviours
  are silently skipped.
- **`-behaviour`/`-behavior` attribute parsing**: These attributes are now fully
  parsed into the AST (`BehaviourAttr` struct with name and span) instead of being
  discarded as `Attr::Unknown`. Both British and American spellings are supported.

### Tests
- 7 new behaviour callback tests: all callbacks present (no warning), missing
  single callback, missing init for supervisor, dual behaviour validation,
  unknown behaviour (no warning), American spelling, optional callbacks omitted.
- **Total**: 1112 Rust unit tests + 240 end-to-end tests (1352 total)

## Module Name & Binary Segment Validation (2026-04-01)

### Features
- **Module name vs filename mismatch warning**: Warns when `-module(Name)` does
  not match the source filename (e.g., `-module(goodbye)` in `hello.erl`),
  matching OTP's `{module_name, Mod, Filename}` diagnostic. Emits a warning
  (not error) with code `module_name_mismatch` and a hint suggesting the fix.
  Works in both CLI compilation and LSP.
- **Binary segment type specifier validation**: Compile-time detection of invalid
  binary segment combinations that OTP's compiler rejects. Catches float segments
  with invalid sizes (must be 16, 32, or 64), signedness on non-integer types,
  endianness on binary segments, and size/unit on UTF types. Emits error
  diagnostics with code `invalid_binary_segment`.

### Tests
- 4 new module name mismatch tests: matching name, mismatched name (verifies
  warning severity), full path handling, and no-filename (None) case.
- 9 new binary segment validation tests covering all validation rules.

## Fault-Tolerant Parser (2026-04-01)

### Features
- **Fault-tolerant parsing**: `parse_module()` now always returns a partial AST
  alongside any errors, instead of discarding all valid forms on the first error.
  The parser synchronizes on `.` (form boundaries) and continues — if 1 out of
  20 functions has a syntax error, the other 19 still produce valid AST nodes.
- **LSP partial AST support**: The LSP server uses the partial AST for semantic
  tokens, hover, goto-def, completions, and project indexing even when the file
  contains syntax errors. Previously, a single parse error would cause all IDE
  features to stop working for the entire file.
- **New `ParseResult` type**: Replaces the previous `Result<Module, Vec<ParseError>>`
  return type with a struct that always contains both a `Module` and any `errors`.
  CLI compilation still blocks on parse errors.

### Tests
- 5 new parser unit tests for fault-tolerant parsing: partial parse with broken
  function in the middle, broken attribute recovery, multiple errors with valid
  forms preserved, error span verification, and no-regression on valid files.
- **Total**: 1077 Rust unit tests + 244 end-to-end tests (1321 total)

## OTP 21+ Storage Primitives (2026-03-28)

### Features
- **`persistent_term` module**: Read-optimized global key-value storage (OTP 21+).
  `put/2`, `get/1,2`, `erase/1`, `info/0`. Values are deep-copied into shared
  storage using ETS infrastructure (`TermKey`, `CompactHeap`, `deep_copy`).
  Fast path for immediate keys (atoms, small ints) avoids TermKey serialization.
  Uses `parking_lot::RwLock` for fast uncontended reads. Writes are 3x faster
  than BEAM; reads ~4x slower (deep-copy vs BEAM's zero-copy). Overwrite and
  erase are 900-4000x faster (no global GC).
- **`counters` module**: Lock-free atomic counter arrays (OTP 22+).
  `new/2`, `get/2`, `put/3`, `add/3`, `sub/3`, `info/1`. Raw pointer stored
  directly in Erlang reference term — zero-overhead access path with no
  registry lookup, RwLock, or Arc clone. On par with BEAM performance.
- **`atomics` module**: Atomic 64-bit integer arrays with CAS (OTP 22+).
  `new/2`, `get/2`, `put/3`, `add/3`, `sub/3`, `add_get/3`, `sub_get/3`,
  `exchange/3`, `compare_exchange/4`, `info/1`. Same direct-pointer
  optimization as counters. Supports `[{signed, true|false}]` option.
  On par with BEAM performance.
- **21 new BIF entries** registered in the unified BIF table with FFI bindings
  and `erlang:apply/3` dynamic dispatch support.

## `nera check` Command (2026-03-26)

### Features
- **`nera check`**: New subcommand that runs the full front-end pipeline
  (parse, preprocess, IR lowering, validation) without code generation or
  linking. Catches syntax errors, undefined variables, unresolved calls, and
  emits warnings — much faster than a full `nera build`. Supports the same
  source discovery flags as `build`: `--src`, `-I`/`--include`, `--deps-dir`,
  `--no-stdlib`, `--no-warnings`, and `-v`/`--verbose`.
- **Refactored compilation pipeline**: Extracted shared front-end into a
  reusable `check()` function. `compile()` now calls `check()` for parsing
  and validation, then continues with codegen and linking. This is the
  prerequisite for future LSP integration.

## Dependency Management (2026-03-23)

### Features
- **`nera init`**: Initialize a nera project in the current directory.
  Generates `nera.toml` with project name derived from directory name,
  creates `src/` if missing, and adds `.nera/` to `.gitignore`.
- **`nera deps get`**: Fetch all dependencies declared in the `[deps]`
  section of `nera.toml`. Supports three dependency sources:
  - **hex.pm**: `jsx = "3.1.0"` — downloads tarball from `repo.hex.pm`,
    extracts `contents.tar.gz` into `.nera/deps/<name>/`.
  - **git**: `{ git = "...", tag/branch/rev = "..." }` — shallow clone
    via `git` CLI, `.git/` removed after clone to save space.
  - **path**: `{ path = "../shared_utils" }` — symlinked into `.nera/deps/`.
- **`nera deps add <name> [version]`**: Add a hex.pm dependency to
  `nera.toml` and fetch it. Queries hex.pm API for latest version if
  no version specified. TOML manipulation preserves user comments and
  formatting.
- **Build integration**: `nera build` auto-discovers `.nera/deps/` when
  a `nera.toml` exists. Each subdirectory is scanned as an OTP application
  (`src/*.erl` + `include/`). No manual `--deps-dir` flag needed.
- **`nera new` updated**: `.gitignore` template now includes `.nera/`.

### Tests
- 39 new unit tests covering DepSpec deserialization (6 tests),
  find_deps_section_end (5), add_dep_to_toml (8), update_gitignore (6),
  resolve_path_dep (2), cmd_deps_get orchestration (5), cmd_deps_add (1),
  NeraToml integration (2), cmd_init (1), deterministic ordering (1),
  TOML round-trip validity (1), prefix collision (1).
- **Total**: 659 Rust unit tests + 232 end-to-end tests (891 total)

## Send Path Optimization (2026-03-23)

### Features
- **`direct_copy_message` in send path**: Direct-to-heap send now uses
  `direct_copy_message` instead of `deep_copy_term`, skipping the HashMap
  forwarding table for simple terms (tuples of immediates + refc binaries).
- **MakeTuple + Send fusion**: New IR optimization pass `fuse_make_tuple_send`
  detects single-use tuples immediately sent to another process and fuses them
  into a `SendDirect` instruction. The fused instruction constructs the tuple
  directly on the receiver's heap, avoiding sender heap allocation entirely.
- **`nera_rt_send_tuple` FFI**: New FFI function for fused sends (arity ≤ 4).
  Handles direct-to-heap, lock-free fragment, and self-send paths. Builds
  `InlineTuple`/`SimpleTuple` fragments directly from raw elements without
  intermediate tuple allocation.

## Embedded Stdlib (2026-03-23)

### Features
- **Embedded stdlib sources**: Standard library `.erl` files are now embedded
  directly in the compiler binary via `include_str!` and a `build.rs`
  auto-discovery script. The compiler no longer requires external stdlib files
  on the filesystem — it is fully self-contained for stdlib compilation.
  Filesystem stdlib still takes priority when present, allowing local overrides
  for development and debugging.

## Bitstrings & Performance Hardening (2026-03-23)

### Features
- **True bitstring support**: Binary header now stores bit count instead of byte
  count. `byte_size = (bits+7)/8`. `is_binary/1` requires `bits%8==0`;
  `is_bitstring/1` matches any binary/bitstring. Display shows trailing partial
  byte as `Value:Bits`. All binary IR, lowering, codegen, and runtime now use
  bit offsets throughout.
- **FastMailbox ring buffer**: Replaced `VecDeque<ErlTerm>` with `#[repr(C)]`
  power-of-2 ring buffer for the process mailbox. Index wrapping via `& (cap-1)`.
  GC uses `gather_roots()`/`scatter_roots()`. Field offsets exported for codegen.
- **Inline receive ops**: `receive_peek`, `receive_next`, `receive_accept`
  inlined in Cranelift IR. Fast path: direct ring buffer read/write (no FFI call).
  Slow path: FFI fallback for empty mailbox or selective receive middle-removal.
- **Direct-to-heap send**: `nera_rt_send_message` tries `entry.proc.try_lock()`
  when target is WAITING/READY. If successful, deep-copies directly to receiver's
  heap + mailbox (bypasses SegQueue entirely). Falls back to lock-free SegQueue
  on contention.
- **Register-based reduction counter**: Reduction counter kept in a Cranelift
  `Variable` instead of reloading from `ProcessContext` on every check. Only
  spilled on yield/call boundaries, reducing memory traffic in hot loops.
- **Redundant CheckReductions elimination**: Removed CheckReductions at function
  entry (covered by caller's check) and before self-tail-calls (loop body already
  has YieldCheck at back-edges).

### Bug Fixes
- **reds_var reload in self-tail-call loops**: Self-tail-call loops never yielded
  because `reload_reds_from_ctx()` was at the top of `loop_block`, resetting the
  reduction counter to 4000 on every iteration. Moved to `entry_cl_block` (runs
  once on function entry).
- **Head-recursive stdlib list functions**: Fixed `lists:seq/2,3`,
  `lists:duplicate/2`, and `lists:flatten/1,2` to be tail-recursive with
  accumulator + reverse, preventing stack overflow on large inputs.
- **Scheduler/GC latency**: Reduced p99.9 tail latency by tuning GC threshold
  ramp-up and scheduler wake-up timing.

### Benchmark Results (BEAM OTP 28)

| Benchmark                     | nera   | BEAM   | nera RSS | BEAM RSS |
|-------------------------------|--------|--------|----------|----------|
| binary_send (100K×10KB)       | 25ms   | 15ms   | 27MB     | 63MB     |
| binary_fanout (1000×100KB)    | 0ms    | 1ms    | 10MB     | 58MB     |
| binary_subbinary (100K×100KB) | 0ms    | 1ms    | 5MB      | 56MB     |
| tcp_ping_pong (50K×1KB)       | 1844ms | 1631ms | 7MB      | 56MB     |
| tcp_throughput (100MB bulk)   | 46ms   | 36ms   | 30MB     | 57MB     |
| tcp_connections (100 conns)   | 8ms    | 6ms    | 7MB      | 59MB     |

### Tests
- **Total**: 620 Rust unit tests + 232 end-to-end tests (852 total)

## Performance Optimization Sprint (2026-03-21)

### Runtime Optimizations
- **Generational GC**: Two-generation (young/old) copying garbage collector. Young
  gen uses multi-chunk `Vec<u64>`-backed bump allocator. No write barrier needed
  (Erlang immutability). Minor GC promotes live data to old gen; major GC copies
  everything. Result: tcp_ping_pong -15%, RSS -56%.
- **Lock-free MPSC mailbox**: `crossbeam_queue::SegQueue<MessageFragment>` replaces
  Mutex-based message delivery. Send path: deep-copy to fragment → lock-free push →
  CAS wake. Result: binary_send 170ms → 98ms.
- **Inline small-int arithmetic**: Add, Sub, Mul, Div, Rem, all comparisons, and
  bitwise ops inlined as Cranelift IR with fast-path tag checks. Overflow/mixed-type
  falls back to FFI. Result: binary_subbinary 19ms → 0ms.
- **Inline MakeCons**: Bump-pointer allocation in Cranelift IR with 4KB inline
  region from ProcessContext. Fast path: load cursor, check space, write, bump.
  Slow path refills from bumpalo.
- **Inline hd/tl**: Tag check + pointer load fast path, FFI fallback for badarg.
- **Inline binary ops**: BsMatchStart2, BsStartMatch, BinarySize, BsGetIntegerInline
  (8/16/32/64-bit) all emit Cranelift IR instead of FFI calls.
- **Binary match context**: Lazy sub-binary creation via BsMatchStart2/BsMatchCtxAdvance/
  BsMaterialize. Subbinary benchmark 20ms → 12ms.
- **SimpleTuple + InlineTuple message fragments**: Tuples of immediates/refc binaries
  avoid fragment heap allocation entirely. InlineTuple (arity ≤ 2) is zero-alloc.
  Boxed Heap variant shrinks enum from ~260 to ~80 bytes. Batch allocation in
  copy_to_heap (single alloc_words for tuple + all refc descriptors).
- **True TCO via return_call**: Non-self tail calls use Cranelift `return_call`.
- **Back-edge yield checks**: YieldCheck at CFG back-edges prevents tight-loop starvation.
- **Tail-recursive list comprehensions**: O(1) stack instead of O(N).
- **Batch startup**: Single FFI call for atom interning and function registration.
  Lazy I/O pool (threads spawned on first I/O).
- **Timer cancel fast path**: Atomic check skips Mutex when no timers active.
- **Binary vheap unique-Arc accounting**: GC threshold based on unique Arc count,
  not total descriptor count. Prevents spurious GC cycling when many messages share
  the same refc binary.
- **mio reactor**: Event-driven I/O via epoll/kqueue for TCP. Active-mode sockets
  use reactor-driven reads.

### Benchmark Results (BEAM OTP 28)

| Benchmark                     | nera   | BEAM   | nera RSS | BEAM RSS |
|-------------------------------|--------|--------|----------|----------|
| binary_send (100K×10KB)       | 36ms   | 13ms   | 38MB     | 58MB     |
| binary_fanout (1000×100KB)    | 1ms    | 2ms    | 30MB     | 59MB     |
| binary_subbinary (100K×100KB) | 0ms    | 1ms    | 5MB      | 58MB     |
| tcp_ping_pong (50K×1KB)       | 1597ms | 3194ms | 8MB      | 56MB     |
| tcp_throughput (100MB bulk)    | 41ms   | 37ms   | 11MB     | 56MB     |
| tcp_connections (100 conns)   | 7ms    | 7ms    | 8MB      | 58MB     |

### Tests
- **Total**: 601 Rust unit tests + 221 end-to-end tests

## Process Hardening (2026-03-19)

### Features
- **`process_flag(fullsweep_after, N)`**: Control how many minor GC cycles run
  before a forced major (full-sweep) GC. Wires the existing generational GC
  `max_minor_gcs` to the standard Erlang `process_flag/2` API. Returns the
  previous value.
- **`process_flag(max_heap_size, Words)`**: Kill runaway processes that exceed a
  memory limit. After each time-slice GC, if the heap still exceeds
  `max_heap_size * 8` bytes, the process is terminated with reason `killed`.
  Linked processes receive `{'EXIT', Pid, killed}`.
- **`erlang:hibernate/3`**: Shrink a process to zero heap and suspend until a
  message arrives. On wake, the process calls `M:F(A)` with a fresh heap.
  Preserves mailbox, OTP state (links, monitors, trap_exit), and process
  dictionary. Ideal for long-idle processes that should not hold memory.
- **`spawn_opt/2,4`**: Spawn a process with options. Supports `link`, `monitor`,
  `{fullsweep_after, N}`, `{max_heap_size, Words}`, and `{min_heap_size, Words}`.
  Returns `{Pid, Ref}` when `monitor` is in options, otherwise `Pid`.

### Tests
- 4 new end-to-end tests: `process_flag_fullsweep`, `max_heap_size`,
  `hibernate_basic`, `spawn_opt_basic`
- **Total**: 600 Rust unit tests + 220 end-to-end tests

## OTP Behaviours, ETS & OneCached (2026-03-01)

### Milestone: OneCached memcached server runs end-to-end
- ProcessOne's open-source memcached server compiled and running with nera
- All memcached text protocol commands working: SET, GET, ADD, REPLACE,
  DELETE, INCR, DECR, flush_all
- Uses gen_server, supervisor, application, ETS, gen_tcp, binary pattern
  matching — a real OTP application with supervision trees

### Features
- **OTP behaviours**: `gen_server` (start_link, call, cast, reply, full callback
  dispatch), `supervisor` (one_for_one strategy, max restart intensity),
  `application` (start/stop, app_name → app_name_app convention), `proc_lib`
  (spawn, spawn_link, init_ack). Implemented as compiled Erlang in
  `erlang/stdlib/`.
- **ETS tables**: `ets:new/2`, `ets:insert/2`, `ets:lookup/2`, `ets:delete/1,2`,
  `ets:delete_all_objects/1`, `ets:match_object/2`, `ets:select_delete/2`,
  `ets:tab2list/1`, `ets:info/1,2`, `ets:first/1`, `ets:next/2`. Named tables
  with `{keypos, N}` support.
- **error_logger**: Modern colored timestamped output for `info_msg`, `error_msg`,
  `warning_msg` — red for errors, yellow for warnings, with `HH:MM:SS [level]`
  prefix.
- **New BIFs**: `integer_to_binary/1`, `binary_to_integer/1`, `list_to_binary/1`,
  `binary_to_list/1`, `iolist_to_binary/1`, `binary:split/2,3` (with `[global]`),
  `binary:part/3`, `erlang:system_time/1`, `erlang:monotonic_time/1`,
  `erlang:send_after/3`, `erlang:process_info/1,2`,
  `erlang:is_process_alive/1`, `io_lib:format/2`.
- **gen_tcp enhancements**: `{packet, line}` option parsing in `listen/2`,
  option inheritance from listener to accepted sockets, `{active, once}` mode
  delivering `{tcp, Socket, Data}` messages, `inet:setopts/2`, iolist support
  in `send/2` (recursive flattening of nested lists and binaries).
- **io:format improvements**: Added `~p`, `~d`, `~f` format specifiers, binary
  support for `~s`, stdout flush after output.
- **String escape sequences**: Lexer and parser now correctly handle `\r`, `\n`,
  `\t`, `\\`, `\"`, `\'`, octal escapes in string literals.

### Bug Fixes
- **Multi-clause binary rest pattern**: Fixed pattern compiler scope leak where
  `R/binary` in one function clause would get the wrong VarId from another
  clause. Root cause: shared variable scope across clauses in `compile_column`.
  Fix: push/pop scope per clause isolates bindings.
- **iolist flattening**: `gen_tcp:send` now recursively handles nested lists of
  binaries and integers (was only handling flat lists of integers).
- **String escapes in lexer**: Lexer regex updated from `"[^"]*"` to
  `"([^"\\]|\\.)*"` to allow backslash-escaped characters in string literals.
- **recv_line CRLF stripping**: Active-mode line delivery strips trailing `\r\n`
  before delivering to process (workaround for binary pattern arithmetic size
  limitation).
- **apply/3 dispatch**: Fixed runtime function dispatch through `nera_rt_apply`
  for dynamic calls.

### Tests
- 3 new Rust unit tests for multi-clause binary pattern compilation
- 7 new Rust unit tests for string escape sequence handling
- 55 new end-to-end tests covering OTP behaviours, ETS, process management,
  binary operations, and concurrency patterns
- **Total**: 504 Rust unit tests + 150 end-to-end tests (654 total)

## Compiler Warnings & Diagnostics (2026-02-24)

### Features
- **Compiler warnings**: AST-level analysis pass detecting unused variables,
  unreachable clauses, shadowed variables, and unused functions. Warnings are
  printed to stderr and never block compilation.
- **Colored diagnostics**: Adopted `codespan-reporting` for rustc-quality error
  display with colored output, source snippets, and underlined spans.
- **Reserved keyword checks**: All 27 Erlang reserved words are rejected when
  used as unquoted atom names, with a helpful suggestion to use the quoted form.
- **Reduced parser diagnostic noise**: Redundant token descriptions removed
  from error messages.

## Tooling & Cross-Compilation (2026-02-18)

### Features
- **`nera test` subcommand**: Built-in parallel test runner with colored output,
  pattern filtering, per-test timing, `%% SKIP` support, and configurable timeout.
  Replaces the shell-based `run_tests.sh`.
- **Cross-compilation**: `--target <triple>` and `--linker <path>` flags for
  generating code for a different architecture. Supports macOS (arm64, x86_64),
  Linux (x86_64, arm64), and Windows (x86_64). `scripts/dist.sh` also supports
  `--target`.
- **CLI refactor**: Added subcommands (`new`, `build`, `run`) and unified
  project options via `nera.toml`.
- **`install-local.sh`**: Script for building and installing nera to a local
  prefix (default `~/.local`).
- **Project renamed** from `erlcc` to `nera` (Native Erlang Runtime
  Architecture).

## Async I/O & File Operations (2026-02-24)

### Features
- **Async I/O pool**: Fixed-size pool of OS threads for blocking I/O. FFI
  functions set `STATUS_IO_WAIT`; the codegen call-site bailout automatically
  suspends the process. On I/O completion, the result is written to `ctx.result`
  and the process is re-enqueued.
- **File I/O BIFs**: `file:read_file/1` and `file:write_file/2` for reading
  and writing files.
- **Float binary segments**: `<<X:64/float>>` for constructing and matching
  64-bit IEEE 754 floats in binaries.

### Bug Fixes
- Fixed binary string segment handling.
- Fixed `io_pool` shutdown race condition.

### Tests
- 113 new unit tests across nera-codegen, nera-ir, and nera-runtime.

## Standard Library & Timer (2026-02-23)

### Features
- **`lists` module**: 42 exported functions. Hot-path functions (`reverse`,
  `member`, `keyfind`, `keymember`, `keysearch`, `append/1`, `last`, `nth`)
  as Rust FFI BIFs; higher-order functions (`map`, `filter`, `foldl`, `sort`,
  etc.) as compiled Erlang in `erlang/stdlib/lists.erl`.
- **`maps` module**: 28 exported functions. Hot-path functions (`new/0`,
  `get/2,3`, `find/2`, `put/3`, `remove/2`, `is_key/2`, `keys/1`, `values/1`,
  `to_list/1`, `from_list/1`, `from_keys/2`, `size/1`, `merge/2`, `update/3`,
  `take/2`) as Rust FFI BIFs; higher-order functions (`map/2`, `filter/2`,
  `fold/3`, `foreach/2`, etc.) as compiled Erlang in `erlang/stdlib/maps.erl`.
- **`spawn_monitor/1,3`**: Atomically spawn and monitor a process, returning
  `{Pid, Ref}`.
- **Timer wheel**: Min-heap timer with dedicated timer thread and condvar-based
  worker notifications. Replaces busy-polling with precise deadline-based wakeups.
- **Type/spec parsing**: `-type`, `-spec`, `-opaque`, `-callback`, `-behaviour`,
  and `-export_type` declarations are parsed and silently skipped (nesting-aware
  skip logic).

### Performance
- Reduced scheduler termination latency from ~500ms to ~9ms.

## Registered Processes (2026-02-23)

### Features
- **Process registration**: `register/2`, `whereis/1`, `unregister/1`,
  `registered/0` BIFs for naming processes with atoms
- **Send to registered names**: `Name ! Msg` works when `Name` is a
  registered atom — `nera_rt_send_message` resolves atoms via the global
  registry before dispatching
- **Auto-cleanup on death**: Registered names are automatically removed when
  a process exits (normal, crash, or cascade kill via links)
- **Self-registration safety**: Registering the calling process avoids
  deadlock by using the `ProcessContext.otp_ptr` directly instead of
  re-locking the process Mutex (same pattern as self-send)

### Implementation
- Added `registered_names: Arc<RwLock<HashMap<u32, ProcessId>>>` to
  `SchedulerHandle` and `Scheduler`
- 4 new FFI functions: `nera_rt_register`, `nera_rt_whereis`,
  `nera_rt_unregister`, `nera_rt_registered`
- `unregister_dead_process()` called at all process exit points in
  `worker_loop` and `propagate_exit_signals`
- 4 new BIF table entries (all auto-imported from `erlang` module)
- 3 new end-to-end tests: `register_basic`, `register_send`, `register_process`

## Phase 2: Concurrency (2026-02-19)

### Milestone: ring.erl (100-process ring) runs end-to-end
- A ring of 100 processes passes messages around the ring 10 times
- Produces `Ring complete` on stdout
- Consistent results across repeated runs with 8 worker threads

### Milestone: ping_pong.erl (2-process message passing) runs end-to-end
- Two processes exchange 10 rounds of ping/pong messages
- Produces 21 lines of output: alternating Pong/Ping messages + "Ping done"
- Consistent results across repeated runs with multi-threaded scheduler

### Features
- **Work-stealing scheduler**: N worker threads (one per CPU core) with crossbeam-deque
  work-stealing queues. Atomic runnable_count for race-free termination detection.
- **Process spawn**: `spawn(Module, Function, Args)` creates new lightweight processes
  via the global function table
- **Message passing**: `Pid ! Message` deep-copies terms between process heaps;
  `receive` with pattern matching suspends processes until messages arrive
- **Receive-wait continuation**: Processes save a resume continuation when entering
  receive-wait, allowing the scheduler to re-invoke them at the correct point when
  messages arrive. Resume jumps skip pre-receive side effects via block splitting.
- **Self-tail-call optimization**: Tail-recursive calls to the current function are
  compiled as loops (jump back to entry block) with zero stack growth
- **Function registration**: Compiled functions are registered in a global function
  table at startup, enabling spawn to look up functions by module:function/arity
- **Atomic scheduler termination**: Uses `runnable_count` atomic counter combined with
  process table scan for reliable termination detection without races

### Bug Fixes
- Fixed atom ID mismatch in BinOp true/false and Branch terminator
- Fixed spawn/3 detection in IR lowering (was treated as local call)
- Fixed receive block splitting so resume skips pre-receive instructions
- Fixed `initial_fn` clearing after resume continuation completes normally
- Fixed scheduler premature termination race condition (non-atomic should_terminate)
- Fixed idle_spins never reaching termination threshold when polling waiting processes
- Fixed tail-position clause bodies missing Return terminators (caused SIGILL in ring.erl)
- Fixed linker preferring stale debug staticlib over fresh release build

### Build System
- Linker now prefers release staticlib over debug
- Linker uses executable-relative path discovery for runtime library
- Linker prints the canonical path of the runtime library being linked

## Phase 1: Sequential Programs (2026-02-18)

### Milestone: factorial.erl runs end-to-end
- Computes `10! = 3628800` using recursive function with pattern matching
- Multiple function clauses with guards compile correctly

### Milestone: hello.erl runs end-to-end
- First Erlang program compiled to a standalone native binary
- `io:format("Hello, World!~n")` produces correct output

### Features
- **Lexer** (`logos`): All Erlang tokens including operators, keywords, literals
- **Parser** (recursive descent with Pratt parsing): Modules, functions, pattern
  matching, case/if expressions, guards, all binary operators
- **AST**: Full representation of the supported Erlang subset
- **IR**: Flat SSA-like representation with basic blocks, pattern match compilation
  (Maranget algorithm), tail call detection
- **Cranelift codegen**: Function ABI with ProcessContext, reduction counting at function
  entry, runtime calls for heap allocation, BIF dispatch
- **Runtime**: Tagged 64-bit ErlTerm representation, per-process bump-allocated heaps
  (bumpalo), atom table, io:format BIF, cons/tuple/float allocation
- **Linker**: Produces standalone native binaries by linking with libnera_runtime.a

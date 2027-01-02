# nera Feature Support

Status of Erlang language features in the current nera source tree. This does
not imply availability in an older release.

This is an implementation inventory, not a conformance guarantee. The
[2026-10-10 baseline and preview blockers](docs/PROJECT_STATUS.md) take precedence
where runtime or formatter behaviour contradicts a supported marker. See also
[external-project compatibility](COMPATIBILITY.md) for scoped validation results
and known differences from BEAM.

**Legend:** ✅ Supported | 🔶 Partial | ❌ Not yet implemented

## Data Types

| Feature                 | Status | Notes                            |
|-------------------------|--------|----------------------------------|
| Small integers (61-bit) | ✅      | Tagged immediate                 |
| Big integers            | ✅      | Arbitrary precision (num-bigint) |
| Atoms                   | ✅      | Interned in global atom table    |
| Floats (64-bit)         | ✅      | Heap-allocated boxed             |
| Lists (cons cells)      | ✅      | Head/tail, proper and improper   |
| Tuples                  | ✅      | Heap-allocated boxed             |
| Binaries                | ✅      | Byte-aligned, heap-allocated     |
| Maps                    | ✅      | Flat layout, O(n) lookup         |
| Strings                 | ✅      | As lists of Unicode codepoints, including non-ASCII literals; escapes as OTP's scanner reads them in strings, quoted atoms and binaries: named, 1–3 digit octal, `\x41`, `\x{3b1}`, control (`\^A`) and delete (`\d`); an unknown escape such as `\q` drops the backslash, and an illegal one such as `\x4g` is a compile error |
| Pids                    | ✅      | Tagged immediate                 |
| References              | ✅      | Unique per process               |
| Funs/closures           | ✅      | Heap-allocated with captured env |
| Records                 | ✅      | Desugared to tuples at IR level; `_ = Value` supplies omitted fields in creation and `_ = Pattern` matches omitted fields in patterns; quoted record names such as `'Rec'` are supported; field access and update on values of the wrong record type raise `{badrecord, Value}` in ordinary expressions; in explicit guards, field access on such a value fails the guard and record updates are illegal |
| Char literals           | ✅      | $a, $\n, ordinary escapes ($\#), named escapes, 1–3 digit octal escapes ($\013), hexadecimal ($\x41, $\x{3b1}), control ($\^A) and delete ($\d) |
| Base-N integers         | ✅      | 16#FF, 2#1010, etc.              |
| Numeric digit separators | ✅     | Underscores between digits in decimal/base-N integers and float components; formatter preserves numeric lexemes in expressions and patterns |
| Ports                   | 🔶      | Process ports for `spawn` and `spawn_executable`; see [known limits](docs/KNOWN_LIMITS.md) |
| Bitstrings (sub-byte)   | ✅      | Bit-level construction & match   |

## Expressions

| Feature                                     | Status | Notes                         |
|---------------------------------------------|--------|-------------------------------|
| Arithmetic (+, -, *, /)                     | ✅      | Integer and float; a zero divisor for `/` and a float result beyond the float range raise `badarith` |
| Integer division (div, rem)                 | ✅      |                               |
| Comparison (==, /=, =:=, =/=, <, >, =<, >=) | ✅      | Atoms order by name, as on BEAM; map ordering uses exact keys; `==` retains numeric map-value equality |
| Boolean operators (and, or, not)            | ✅      |                               |
| Short-circuit (andalso, orelse)             | ✅      | Conditional control flow; RHS evaluated only when needed |
| Bitwise (band, bor, bxor, bnot, bsl, bsr)   | ✅      |                               |
| List append/subtract (++, --)               | ✅      | Via FFI calls                 |
| Unary negation (-)                          | ✅      |                               |
| Match operator (=)                          | ✅      | In patterns and body          |
| Send operator (!)                           | ✅      | To PIDs, registered names, `{Name, Node}` and local demonitor aliases; an inactive ordinary reference drops the message |
| Block expressions (begin...end)             | ✅      |                               |
| List comprehensions                         | ✅      | Generator patterns checked before filters/body; `<-` skips a mismatch and the OTP 28 strict list generator `<:-` raises `{badmatch, Element}`; filters stop at the first `false`; a filter that is not a guard test and returns neither `true` nor `false` raises `{bad_filter, Value}`; keys/sizes read outer or earlier-generator inputs; a non-list source or improper tail raises `{bad_generator, Term}` |
| Fun expressions (fun(...) -> ... end)       | ✅      | Closure capture includes head keys/sizes and nested callee expressions |
| Fun references (fun F/A, fun M:F/A)         | ✅      | Local and remote, including quoted names such as `fun erlang:'+'/2`; imported functions require `fun M:F/A`, as on BEAM |
| Try/catch/after                             | 🔶      | throw/error/exit; bound pattern variables compare with `=:=`; resumed outer handlers regression-tested (P0-1 repaired) |
| Throw/exit/error                            | ✅      | Via ProcessContext status     |
| Binary comprehensions                       | ✅      | List + pattern-sized binary generators; bodies of any bit length; non-bitstring bodies raise badarg; bad generator sources raise `{bad_generator, Term}`; non-boolean filters raise `{bad_filter, Value}` as in list comprehensions |
| Catch expression                            | 🔶      | Immediate and resumed catch cases regression-tested (P0-1 repaired); bare `catch Expr` as a call argument, list or tuple element |
| Implicit string concatenation               | ✅      | Adjacent strings merged       |
| Record index (#rec.field)                   | ✅      | Returns 1-based field index   |
| Named funs (fun Name(...) -> ... end)       | ✅      | With self-recursion           |
| 3-part catch (Class:Reason:Stacktrace)      | ✅      | OTP 21+ binding; raising function first, then callers, 8 frames at most, as on BEAM |
| maybe expression (OTP 25+)                  | ✅      | `?=` cond match, else clauses, bare `catch Expr` at the start of the body |
| Map comprehensions (OTP 26+)                | ✅      | `#{K => V \|\| ...}` and `K := V <- Map` generators, relaxed and strict (`<:-`); expanded to `maps:from_list/1` over `maps:to_list/1` pairs |
| record_info/2, is_record/2,3                | ✅      | Literal record name and kind, local or `erlang:is_record`; expanded from the record definition, as `erl_expand_records` does |
| Triple-quoted strings (OTP 27+)             | ✅      | EEP 64: verbatim, closing line's indentation removed, as `erl_scan` |
| Sigils (OTP 27+)                            | ❌      |                               |

## Control Flow

| Feature                | Status | Notes                              |
|------------------------|--------|------------------------------------|
| case...of...end        | ✅      | Full Maranget pattern compilation  |
| if...end               | ✅      | Guard sequences                    |
| receive...end          | ✅      | With resumable continuations       |
| receive...after...end  | ✅      | Timeout support                    |
| Function clauses       | ✅      | Multi-clause with pattern matching |
| Guards                 | ✅      | Guard expressions and sequences    |
| Tail call optimization | ✅      | True TCO via Cranelift return_call |

## Pattern Matching

| Feature                       | Status | Notes                         |
|-------------------------------|--------|-------------------------------|
| Variables                     | ✅      |                               |
| Wildcards (_)                 | ✅      |                               |
| Underscore variables (_Var)   | ✅      | Repeated vars in patterns     |
| Integer literals              | ✅      | Arbitrary precision; decimal and Base#Digits, positive/negative |
| Float literals                | ✅      | A literal beyond the float range is an `illegal float` compile error |
| Atom literals                 | ✅      |                               |
| String literals               | ✅      | Compiled to list patterns     |
| Tuple patterns                | ✅      | With arity discrimination     |
| List patterns ([H\|T])        | ✅      | Head/tail destructuring       |
| Nil pattern ([])              | ✅      |                               |
| Binary patterns (<<...>>)     | ✅      | Byte and bit-level segments   |
| Map patterns (#{K := V})      | ✅      | Key presence + binding        |
| Record patterns               | ✅      | Desugared to tuple patterns   |
| Alias patterns (X = Pat)      | ✅      |                               |
| Nested patterns               | ✅      | Arbitrary depth               |
| Maranget decision trees       | ✅      | Optimal compilation           |
| Binary /rest patterns         | ✅      | <<H:8, Rest/binary>>; remainder must be divisible by the effective unit (8 bits by default) |
| Bound binary segment values   | ✅      | <<X:8, R/binary>> with X bound compares with =:= |
| Guard expressions in patterns | ✅      |                               |
| Bit-level patterns (<<X:3>>)  | ✅      | Sub-byte extraction           |
| List prefix (`[$a] ++ R`)     | ✅      | Integer/character lists and strings; desugared to cons patterns |

## Binary Operations

| Feature                         | Status | Notes                    |
|---------------------------------|--------|--------------------------|
| Binary construction (<<1,2,3>>) | ✅      | Every segment value and size is evaluated, left to right, before any segment is checked |
| Binary segment specifiers | ✅ | OTP-compatible signed UTF and ignored flags, repeated declarations and binary alias units; conflicting types, signs, endianness or units are compile errors with OTP's conflict message |
| Segment sizes (<<X:16>>)        | ✅      | Any bit count            |
| Big endian (default)            | ✅      |                          |
| Little endian (/little)         | ✅      |                          |
| Native endian (/native)         | ✅      |                          |
| Signed/unsigned                 | ✅      |                          |
| /integer type                   | ✅      |                          |
| /binary type (rest capture)     | ✅      |                          |
| /float type                     | ✅      | IEEE 754, 16/32/64 bits (default 64); 32-bit segments round integers in BEAM's small-integer range directly to binary32 |
| /utf8, /utf16, /utf32           | ✅      | Construction + matching; `/native` is the machine's byte order |
| String segments in binary construction | ✅ | One segment per codepoint with the string's own size, unit, type and flags (`<<"é":16>>` is `<<0,233>>`); default 8-bit segments truncate each codepoint; `/utf8`, `/utf16` and `/utf32` encode it |
| String segments in binary patterns | ✅ | One segment per codepoint; default values above 255 never match (BEAM semantics); UTF-8/16/32 patterns compare decoded codepoints; a size or a non-UTF type (`<<"ab":16>>`, `<<X, "ab"/binary>>`) is a compile error, as in OTP |
| Bit-level sizes                 | ✅      | Sub-byte segments        |
| Binary comprehensions           | ✅      | List + pattern-sized binary generators; bodies of any bit length; non-bitstring bodies raise badarg; bad generator sources raise `{bad_generator, Term}`; non-boolean filters raise `{bad_filter, Value}` as in list comprehensions |

## Built-in Functions (BIFs)

Unqualified names follow the committed **OTP 29.0.4** auto-import catalogue,
not the native implementation table. Recognizing a name does not implement it:
strict builds still reject unavailable targets, while the existing explicit
`defer_undefined` project option retains runtime dispatch.

Explicit `-import(Module, [Function/Arity])` selects that module. Local functions
otherwise override auto-imports, with OTP 29 clash warnings at body calls and
import declarations. Imported local fun references require `fun Module:Function/Arity`;
conflicting imports and import/local definitions remain errors.

`-compile(no_auto_import)` disables all implicit imports;
`-compile({no_auto_import, [length/1]})` disables selected signatures.
These options accumulate across attributes and work inside compile-option lists.
Selective lists ignore non-signature entries, as OTP does.
Suppressed calls and fun references must resolve locally or through an explicit
import. Unqualified guard calls cannot use shadowed or suppressed names, except
legal explicit reimports from `erlang`. Compiler-specific record test/info forms
currently report unsupported features, not native availability.

**Source compatibility:** the former Nera-only auto-imports now require prefixes:
`erlang:make_tuple/2,3`, `erlang:append_element/2`, `erlang:phash2/1,2`,
`erlang:get_stacktrace/0`, `erlang:monotonic_time/0,1`, `erlang:system_time/1`,
`erlang:hibernate/3`, `erlang:start_timer/3`, and `erlang:cancel_timer/1,2`.
Their existing qualified Nera support is unchanged; qualification does not restore
APIs removed from OTP itself, such as `get_stacktrace/0`.

Maintainers with OTP 29.0.4 installed can verify the catalogue with
`python3 scripts/update-otp-auto-imports.py --check`; end users need no OTP install.

### erlang module

| Function            | Status |
|---------------------|--------|
| abs/1               | ✅      |
| max/2               | ✅      |
| min/2               | ✅      |
| length/1            | ✅      |
| hd/1                | ✅      |
| tl/1                | ✅      |
| element/2           | ✅      |
| tuple_size/1        | ✅      |
| setelement/3        | ✅      |
| byte_size/1         | ✅      | Rounds partial final bytes up, including deferred pattern segments and guards; non-bitstrings raise badarg and fail guards; direct, apply, variable module/function and fun reference calls |
| bit_size/1          | ✅      | Non-bitstrings raise badarg; guards on a non-bitstring fail; direct, apply, variable module/function and fun reference calls |
| map_get/2           | ✅      |
| is_map_key/2        | ✅      | Auto-imported; guards, negated guards and bodies; non-maps raise badmap |
| map_size/1          | ✅      | Non-maps raise badmap; guards on a non-map fail |
| is_integer/1        | ✅      |
| is_float/1          | ✅      |
| is_number/1         | ✅      |
| is_atom/1           | ✅      |
| is_list/1           | ✅      |
| is_tuple/1          | ✅      |
| is_pid/1            | ✅      |
| is_binary/1         | ✅      |
| is_map/1            | ✅      |
| is_function/1,2     | ✅      |
| is_bitstring/1      | ✅      | Direct, apply, variable module/function and fun reference calls; false for non-bitstrings |
| is_reference/1      | ✅      |
| is_boolean/1        | ✅      |
| atom_to_list/1      | ✅      |
| list_to_atom/1      | ✅      |
| list_to_existing_atom/1 | ✅  |
| binary_to_existing_atom/1,2 | ✅ | /1: UTF-8; /2: latin1, unicode or utf8; invalid or missing names raise badarg |
| integer_to_list/1,2 | ✅      | Base 2..36 for /2     |
| list_to_integer/1   | ✅      |                       |
| list_to_integer/2   | ✅      | Base 2..36; flat ASCII lists, optional sign, bignums; badarg like BEAM |
| list_to_float/1     | ✅      | BEAM's text: digits around a `.` or `,` radix, optional sign and exponent, ends at a NUL; badarg beyond the float range, also for the digits before a `,`; zero below it |
| float_to_list/1,2   | ✅      | /1: signed, padded scientific exponent; /2: short, decimals, scientific and compact options |
| list_to_tuple/1     | ✅      |
| tuple_to_list/1     | ✅      |
| self/0              | ✅      |
| spawn/1             | ✅      | Closures and external funs; nonzero arity fails with child badarity |
| spawn/3             | ✅      | Dispatched as `apply/3`: exported functions, BIFs and native calls such as `file:write_file/2`; the call's errors, including `undef` for a private function, occur in the child; an improper argument list raises caller badarg |
| spawn_link/1        | ✅      | Zero-arity closures and external funs; nonzero arity raises caller badarg |
| spawn_link/3        | ✅      | Dispatched as `spawn/3`; atomic link |
| spawn_monitor/1     | ✅      | Zero-arity closures and external funs; nonzero arity raises caller badarg |
| spawn_monitor/3     | ✅      | Dispatched as `spawn/3`; atomic monitor |
| make_ref/0          | ✅      |                       |
| register/2          | ✅      |                       |
| whereis/1           | ✅      |                       |
| unregister/1        | ✅      |                       |
| registered/0        | ✅      |                       |
| link/1              | ✅      |                       |
| unlink/1            | ✅      |                       |
| monitor/2           | ✅      | Process PID, local registered name, or `{Name, node()}`; missing targets report `noproc` in `'DOWN'`. |
| monitor/3           | ✅      | Only `monitor(process, Pid, [{alias, demonitor}])` for local PIDs. `!` and `erlang:send/2,3` can send through the resulting alias until demonitor or either process exits. |
| demonitor/1         | ✅      |                       |
| demonitor/2         | ✅      | `flush` and `info` options |
| process_flag/2      | ✅      | trap_exit, fullsweep_after, max_heap_size (integer or default-policy size map); nondefault kill/logging/shared-binary policies remain unsupported |
| garbage_collect/0   | ✅      | Full collection after saving compiled roots; returns true on resumption. Other arities are not implemented. |
| hibernate/3         | ✅      | Shrink heap to zero, wake on message; the wake call is dispatched as `spawn/3`; Args that is not a proper list raises caller badarg |
| spawn_opt/2         | ✅      | Closures and external funs + options (link, monitor, heap); nonzero arity fails with child badarity |
| spawn_opt/4         | ✅      | Dispatched as `spawn/3` + options         |
| put/2               | ✅      | Exact (`=:=`) keys, including numeric types within compounds; returns old value or `undefined` |
| get/1               | ✅      | Exact key lookup; returns value or `undefined` |
| erase/1             | ✅      | Exact key removal; returns old value or `undefined` |
| get/0               | ✅      | Enumerate process-local key/value pairs without removing entries; order unspecified |
| erlang:unique_integer/0 | ✅   | Unique across processes in one runtime; options arity not implemented |
| os:timestamp/0      | ✅      | Wall-clock `{MegaSeconds, Seconds, MicroSeconds}` |
| get_keys/0,1        | ✅      | All keys or keys whose values match exactly (`=:=`); order unspecified |
| error/1             | ✅      |                       |
| error/2             | ✅      | Raises error:Reason through direct, apply and fun calls; Args is not kept, so the top stacktrace frame shows the arity, not the arguments |
| error/3             | 🔶      | Raises error:Reason through direct, apply and fun calls; Args and Options are accepted but not kept in the stacktrace, including error_info metadata |
| exit/1,2            | ✅      |                       |
| throw/1             | ✅      | Direct, apply and fun reference calls, including `fun erlang:throw/1` |
| apply/2,3           | ✅      | Via nera_rt_apply; Args that is not a proper list (not a list, or an improper tail) raises badarg without calling the function; a missing function raises undef with a stacktrace that starts with `{M, F, Args, []}` |
| node/0,1            | 🔶     | Local node is `nonode@nohost`; /1 accepts local PIDs, references and ports, otherwise badarg; distribution is not supported. |
| append_element/2    | ✅      |                       |
| integer_to_binary/1,2 | ✅    | Base 2..36 for /2     |
| binary_to_integer/1,2 | ✅      | Optionally signed digits in the requested base (decimal for /1); underscores and bitstrings with a partial last byte raise `badarg` |
| binary_to_float/1   | ✅      | Same float text grammar as `list_to_float/1`: `.` or `,` radix, stops at NUL; partial-byte bitstrings raise `badarg` |
| list_to_binary/1    | ✅      |                       |
| bitstring_to_list/1 | ✅      | Full bytes plus an optional short bitstring tail |
| crypto:hash/2       | ✅      | md5, sha, sha224, sha256, sha384, sha512 over iodata; other types badarg (plain, not OTP's `{badarg, Where, Text}`); direct, apply and fun calls |
| crypto:strong_rand_bytes/1 | ✅ | OS secure generator; badarg for negative or non-integer N |
| crypto:mac/4, macN/5, pbkdf2_hmac/5 | ✅ | HMAC over md5, sha, sha224, sha256, sha384 and sha512; errors are OTP's `{badarg, {File, Line}, Text}`; cmac and poly1305 raise notsup; mac/3 only raises |
| crypto:hash_equals/2, exor/2, bytes_to_integer/1, mod_pow/3, rand_uniform/2, supports/0 | ✅ | mod_pow takes non-negative integers or binaries; rand_uniform/2 accepts any integer bounds with Lo < Hi; supports/0 lists only what works |
| crypto:crypto_one_time/4,5, crypto_init/4, crypto_update/2 | ✅ | AES 128, 192, 256 in CBC, CTR, CFB128 (one-shot only) and ECB; padding none, pkcs_padding or zero (streaming: none only) |
| crypto:crypto_one_time_aead/6,7 | ✅ | AES-GCM and ChaCha20-Poly1305, tags of 1 to 16 bytes (ChaCha20-Poly1305 takes 16 only); GCM needs a 12-byte IV |
| crypto:generate_key/2,3, compute_key/4 | ✅ | ecdh on secp256r1, secp384r1, secp521r1 and x25519, eddh x25519, eddsa ed25519, rsa 2048, 3072 or 4096 bits with exponent 65537 |
| crypto:sign/4,5, verify/5,6 | ✅ | ecdsa (SHA-224/256/384/512 on each curve), eddsa (ed25519), rsa PKCS#1 v1.5 and PSS (PSS needs an explicit `rsa_pss_saltlen` of -1 (digest length) or a length up to 65535 that the key and digest leave room for; the default and -2 raise notsup); ecdsa and eddsa take no options; `{digest, D}` messages raise notsup |
| crypto:public_encrypt/4, private_decrypt/4, public_decrypt/4 | ✅ | RSA PKCS#1 v1.5 and OAEP (sha, sha256, sha384, sha512; the label digest equals the MGF1 digest); `private_encrypt/4` raises notsup because aws-lc-rs has no raw private operation; finite-field DH through `generate_key/2,3` and `compute_key/4`; `ec_curves/0` lists secp256r1, secp384r1, secp521r1 |
| public_key:pem_decode/1, pem_encode/1, pem_entry_decode/1,2, pem_entry_encode/2,3 | ✅ | OTP 29.1.3's code; PBES2, PBES1 and DEK-Info protected keys |
| public_key:der_decode/2, der_encode/2, pkix_decode_cert/2, pkix_encode/3, pkix_sign_types/1, pkix_verify_hostname_match_fun/1 | ✅ | OTP 29.1.3's generated ASN.1 modules on a BER tag-length-value codec in Rust (`asn1rt_nif:decode_ber_tlv/1`, `encode_ber_tlv/1`); records match OTP's `public_key.hrl`, which `-include_lib("public_key/include/public_key.hrl")` finds without OTP |
| ssl:connect/2,3,4, send/2, recv/2,3, close/1,2, shutdown/2, controlling_process/2, peername/1, sockname/1, getstat/1,2 | ✅ | TLS 1.2 and 1.3 client on rustls and aws-lc-rs. One process owns the TCP socket and reads it through `gen_tcp` and `inet`, so the Unix reactor and Windows share every line. `connect/2,3` upgrades a connected `gen_tcp` socket |
| ssl:setopts/2, getopts/2 | ✅ | `{active, false \| once \| true \| N}` with `ssl`, `ssl_closed`, `ssl_error` and `ssl_passive` messages; `{packet, _}`, `mode`, `binary`, `list`; other options go to the TCP socket |
| ssl:connect options: verify, cacerts, cacertfile, server_name_indication, customize_hostname_check, versions, alpn_advertised_protocols, certfile, keyfile, cert, key, ciphers | ✅ | `verify_peer` is the default and needs trust anchors, as in OTP; the host name is checked unless SNI is disabled; `verify_fun`, `depth`, `crl_check`, `partial_chain`, `signature_algs` and a custom `customize_hostname_check` are refused, never skipped |
| ssl:listen/2, transport_accept/1,2, handshake/1,2,3, handshake_continue/3, handshake_cancel/1 | ✅ | TLS 1.2 and 1.3 server; accepted transport handoff; hello pause reports SNI and ALPN; no `gen_tcp` server upgrade |
| ssl:listen and handshake options: certfile, keyfile, cert, key, cacerts, verify, fail_if_no_peer_cert, alpn_preferred_protocols, versions, handshake | ✅ | Client certificate verification and optional or required peer certificates; unsupported certificate rules are refused |
| ssl:peercert/1, negotiated_protocol/1, connection_information/1,2 | ✅ | The peer's certificate in DER; ALPN; protocol, cipher suite and SNI |
| ssl:versions/0, cipher_suites/2,3, filter_cipher_suites/2, str_to_suite/1, suite_to_str/1, suite_to_openssl_str/1, format_error/1, start/0,1, stop/0 | ✅ | Nine suites; the lists describe what Nera offers |
| public_key:sign/3,4, verify/4,5, encrypt_public/3, decrypt_private/3, generate_key/1, compute_key/2 | ✅ | RSA, EC and Ed25519 on the crypto backend; `{digest, D}` messages raise notsup as in `crypto:sign/4,5`; RSA, EC (P-256, P-384, P-521) and DH key generation |
| public_key:cacerts_get/0 | ✅ | Linux and BSD bundle files; macOS exports both system keychains with `security`; Windows reads the ROOT store of the current user and local machine through CryptoAPI, which no test here has run |
| list_to_bitstring/1 | ✅      | Bytes and bitstrings, nested lists and bitstring tails, packed bit by bit; direct, apply and fun calls |
| os:getenv/1        | ✅      | Character-list names (including nested lists), Unicode environment values; no getenv/0 or mutation APIs |
| binary_to_list/1    | ✅      |                       |
| iolist_size/1       | ✅      | Nested lists, binary tails, badarg |
| iolist_to_binary/1  | ✅      |                       |
| universaltime/0     | ✅      | UTC date/time, whole seconds; direct and dynamic calls |
| system_time/1       | ✅      | second, millisecond   |
| monotonic_time/1    | ✅      | second, millisecond   |
| erlang:send/2,3     | ✅      | Direct and dynamic calls; pid, registered name, or `{Name, Node}`. `/2` returns the message; `/3` accepts `noconnect`, `nosuspend`, and `priority`. `priority` does not reorder sends to these destinations. Nonlocal sends are dropped; `/3` returns `noconnect` if requested, otherwise `ok`. |
| send_after/3        | ✅      | Pending delivery keeps the scheduler alive; no OS thread per pending timer |
| start_timer/3       | ✅      | Pending delivery keeps the scheduler alive; no OS thread per pending timer |
| cancel_timer/1,2    | ✅      | Cancels send_after/start_timer; async/info boolean options; already sent messages remain |
| binary_part/3       | ✅      |                       |
| process_info/2      | ✅      | Item atom or list; see notes below |
| is_process_alive/1  | ✅      | Exited processes return `false` before their process table entry is removed. |
| halt/0,1            | ✅      | Immediate termination |
| make_tuple/2,3      | ✅      |                       |
| atom_to_binary/1,2  | ✅      | /1: UTF-8; /2: latin1, unicode or utf8; latin1 rejects characters above 255 |
| float_to_binary/1,2 | ✅      | Same text and options as float_to_list/1,2 |
| binary_to_atom/1,2  | ✅      | /2: latin1, unicode or utf8; 255-character limit |
| round/1             | ✅      |                       |
| trunc/1             | ✅      |                       |
| float/1             | ✅      | Rounds to the nearest float, ties to even; `badarg` for an integer beyond the float range |
| ceil/1              | ✅      | OTP 20+              |
| floor/1             | ✅      | OTP 20+              |
| phash2/1,2          | ✅      |                       |
| term_to_binary/1    | ✅      | ETF v131 encoding     |
| binary_to_term/1,2  | 🔶      | ETF subset; /2 supports `safe` and `used`; rejects non-finite floats and PIDs from another node or with nonzero creation |
| size/1              | ✅      | Deprecated but common |
| raise/3             | ✅      | Re-raise with the first 8 supplied frames, preserving list-valued argument fields |
| Operator functions  | ✅      | The 29 operators OTP 29 exports as functions, such as `erlang:'+'/1,2`, `'=:='/2`, `'++'/2` and `'!'/2`: direct, last, apply, variable module/function and fun reference calls; arithmetic, boolean and comparison ones in guards. Direct operator errors report the caller first; see [tail-call traces](#tail-call-traces) for dynamic calls. |
| process_info/1      | ✅      | All-info form         |

process_info items supported: `registered_name`, `message_queue_len`,
`messages`, `links`, `monitors`, `monitored_by`, `trap_exit`, `status`,
`reductions`, `heap_size`, `memory`, `dictionary`, `current_stacktrace`,
`group_leader` (stored leader, inherited on spawn), `priority` (`normal` or
`low`). Unknown items raise `badarg`; a dead pid returns `undefined`.

For a live unnamed process, `process_info(Pid, registered_name)` returns `[]`,
`process_info(Pid, [registered_name])` returns `[{registered_name, []}]`, and
`process_info(Pid)` omits `registered_name`.

`process_info(self(), current_stacktrace)` reads the caller's current compact
call stack, innermost frame first. For another process suspended in `receive`,
`process_info(Pid, current_stacktrace)` shows the frames active at suspension.
This can omit outer callers if the process has already resumed and suspended
again. In other states, it still reads the last saved exception trace, which
can be empty or stale, not a live stack as on BEAM.

### io module

| Function | Status |
|----------|--------|
| format/1 | ✅      |
| format/2 | ✅      |
| fwrite/2 | ✅      |
| put_chars/1 | 🔶 | UTF-8 chardata to standard output; group-leader I/O capture is not implemented |

Supported format directives: `~w` (write term), `~p` (basic term rendering),
`~s` (Latin-1 string/iodata), `~ts` (Unicode chardata),
`~tw`/`~tp` (Unicode term modifiers), `~d` (legacy decimal extension),
`~b`/`~B` (integer with optional radix), `~x`/`~X` (integer with supplied
prefix), `~+`/`~#` (integer with radix prefix), `~f`/`~e`/`~g` (float),
`~c`/`~tc` (character), `~W`/`~P` (depth-limited term writers), `~n`
(newline), `~~` (tilde) and `~i` (ignore).

`io:format/2`, `io:fwrite/2` and `io_lib:format/2` share field parsing:
`~F.P.PadControl` accepts literal fields or `*` arguments, including negative
widths for left adjustment. Term/integer overflow prints stars; string fields
truncate/pad; floats use decimal precision and BEAM-style rounding (six digits
by default). For example, `~.3f` prints `0.019` for `0.019`, while `~5w ~w`
prints `    a b` for `[a,b]`. Malformed fields and missing/extra arguments raise
`badarg` before stdout output. `~p` and `~P` fields consume their arguments but
do not implement pretty-printer line wrapping/indentation. `~p` and `~tp` write a
nonempty proper list as a string, as OTP does with its default Latin-1
printable range, when every element is a code from 32 to 126 or 160 to 255,
or `\n`, `\r`, `\t`, `\v`, `\b`, `\f` or `\e`: `[104,105,10]` prints as
`"hi\n"`, while `[104,105,7]` and `[8364]` stay numeric. Plain `~p` also quotes nonempty
printable Latin-1 binaries as `<<"abc">>`. Both apply inside other terms.
Empty binaries, binaries containing nonprintable bytes, and partial-byte
bitstrings keep their numeric form. `~lp` disables both, and `~w` writes
lists and bytes numerically. `~tp` and `~P` still write binaries numerically.
`~W` and `~P` take a term and a depth and replace what lies deeper with `...`,
as OTP does: `[1,2|...]` for `[1,2,3,4,5]` at depth 3, `...` at depth 0 and the
whole term at a negative depth. They differ for maps, where `~W` follows
`io_lib:write/2` and `~P` the pretty printer, and for printable lists:
`~P` and `~tP` write one as a string, whole, at depth 2 or more and at a
negative depth; at depth 1 it is `[...]`. `"hi\n"` at depth 5 prints as
`"hi\n"`, and `["abc","def","ghi"]` at depth 3 as `["abc",[...]|...]`.
`~lP` and `~W` keep lists numeric.
`~w`, `~p`, `~W` and `~P` write atoms as OTP does: bare only when they start
with a lowercase letter and hold only letters, digits, `_` and `@`, and are
not reserved words; otherwise quoted, with escapes inside the quotes
(`'EXIT'`, `'hello world'`, `'maybe'`, `'it\'s'`). Characters above 255 print
as `\x{...}` unless `t` is given.
The term writers display external funs as `fun Module:Name/Arity`, with atom
quoting where needed, for example `fun erlang:'+'/2`. Local funs still use
Nera's `#Fun</Arity>` display.
Unicode string directives decode each binary independently as UTF-8, falling
back to Latin-1 bytes for that entire binary if decoding fails.
The `k` and `K` map-order modifiers are accepted, and `K`
consumes its order argument, but neither changes map output order yet.

### io_lib module

| Function  | Status | Notes                              |
|-----------|--------|------------------------------------|
| format/2  | ✅      | Returns iolist, same directives    |
| fwrite/2  | ✅      | Alias of format/2; accepts composed format strings |

### error_logger module

| Function        | Status | Notes                         |
|-----------------|--------|-------------------------------|
| info_msg/1,2    | ✅      | Colored timestamped output    |
| error_msg/1,2   | ✅      | Red colored error output      |
| warning_msg/1,2 | ✅      | Yellow colored warning output |

These functions use the same message directives and limits as `io:format/2`,
including Unicode `~tp` and `~ts`. They keep the timestamp and level on stderr;
an invalid format or argument list logs a format diagnostic instead of raising.

### maps module

28 exported functions. Hot-path functions as Rust FFI BIFs, higher-order
functions as compiled Erlang in `erlang/stdlib/maps.erl`.

| Function             | Status | Notes         |
|----------------------|--------|---------------|
| new/0                | ✅      | BIF           |
| get/2,3              | ✅      | BIF           |
| put/3                | ✅      | BIF           |
| find/2               | ✅      | BIF           |
| is_key/2             | ✅      | BIF           |
| remove/2             | ✅      | BIF           |
| keys/1               | ✅      | BIF           |
| values/1             | ✅      | BIF           |
| to_list/1            | ✅      | BIF           |
| from_list/1          | ✅      | BIF           |
| from_keys/2          | ✅      | BIF           |
| size/1               | ✅      | BIF; non-maps raise badmap |
| merge/2              | ✅      | BIF           |
| update/3             | ✅      | BIF           |
| take/2               | ✅      | BIF           |
| iterator/1           | ✅      | Erlang stdlib; `none` or `{Key, Value, Next}` iterators, entries in `maps:to_list/1` order; non-maps raise badmap |
| next/1               | ✅      | Erlang stdlib; `none` at the end, badarg for non-iterators |
| map/2                | ✅      | Erlang stdlib |
| filter/2             | ✅      | Erlang stdlib |
| filtermap/2          | ✅      | Erlang stdlib |
| fold/3               | ✅      | Erlang stdlib |
| foreach/2            | ✅      | Erlang stdlib |
| with/2               | ✅      | Erlang stdlib |
| without/2            | ✅      | Erlang stdlib |
| update_with/3,4      | ✅      | Erlang stdlib |
| groups_from_list/2,3 | ✅      | Erlang stdlib |
| intersect/2          | ✅      | Erlang stdlib |
| intersect_with/3     | ✅      | Erlang stdlib |

### gen_tcp module

| Function              | Status | Notes                                        |
|-----------------------|--------|----------------------------------------------|
| listen/2              | ✅      | Supports `{packet, line}`, `binary`, `{ip, Address}`, `{backlog, N}`, `{send_timeout, Ms}`, `{exit_on_close, Bool}` and `{port, P}` options; the last `{port, P}` replaces the port argument, as in OTP, and only the port that wins must be in range |
| accept/1              | ✅      | Inherits listener socket options             |
| recv/2,3              | ✅      | Receive with finite millisecond timeout, zero polling, or infinity. With `exit_on_close` (the default), a read that sees the peer's end closes the socket, as in OTP: `recv` answers `{error, closed}`, an active socket gets `{tcp_closed, Socket}`, and the next `send` answers `{error, closed}`. After a passive close a later `recv`, and every `send` after the first, answers `{error, enotconn}` until `close/1`. With `{exit_on_close, false}` the socket stays open for sending until `close/1` |
| send/2                | ✅      | Binary, iolist (nested lists/binaries). Sends on one socket never interleave: each reaches the peer after the sends called before it. With `{send_timeout, Ms}`, a send that a peer holds for `Ms` milliseconds returns `{error, timeout}` on every backend; the part not yet sent is dropped. A send on a closed socket answers `{error, closed}` |
| close/1               | ✅      |                                              |
| connect/3,4           | ✅      | IPv4 only. `Timeout` bounds the whole `connect/4` call: option handling, waiting for a worker to look up a name, every address and the handover; expiry reports `{error, timeout}`. No attempt starts after the deadline and each one gets only the time left, measured from one absolute deadline. A result, error or exit that arrives at or after the deadline is reported as `{error, timeout}`. The system's name lookup cannot be interrupted: the caller stops waiting for it at the deadline and its result is dropped. If the caller exits during the call, the connected socket is closed. `connect/4` applies a requested `{active, _}` once the socket is the caller's; `connect/3` leaves the socket passive |
| controlling_process/2 | ✅      |                                              |
| accept/2              | ✅      | A connection already queued is taken first, even with timeout 0. Then the listener is polled every 1 to 10 ms until the deadline, and a poll after the deadline takes nothing. `infinity` uses `accept/1`, which waits in the reactor, on every platform. Not available on targets without a nonblocking listener (`{error, enotsup}`) |
| shutdown/2            | ✅      | `read`, `write` or `read_write`; `{error, closed}` after `gen_tcp:close/1` |
| unrecv/2              | ✅      | Puts bytes back in front of the unread data  |

### inet module

| Function    | Status | Notes                                        |
|-------------|--------|----------------------------------------------|
| setopts/2   | ✅      | `{active, once}`, `{active, true}`, `{active, false}`, `{active, N}`, `{packet, line}`, `{packet, raw}`. `{active, N}` adds to a running count, delivers that many messages, then `{tcp_passive, Socket}` and leaves the socket passive; a sum of 0 or less goes passive at once with the notice, and a count outside -32768..32767 is `{error, einval}` before any option changes. Counted data and notices go to the socket's owner at the time they are sent, including after `controlling_process/2`, in wire order; `once` and `true` keep their earlier routing. A list applies options last to first, as OTP does, so the first value of a repeated setting wins. The first active mode decides the mode (`[{active, once}, {active, true}]` is `once`); several `{active, N}` entries add up that way and send one notice for each that runs a count out. Unknown options and malformed values such as `{keepalive, 1}` or `{packet, bad}` return `{error, einval}` without changing options. A non-list or improper list raises `{bad_generator, Tail}`, where `Tail` is the part that is not a list |
| port/1      | ✅      | Returns the socket’s local port, or `{error, einval}` after `gen_tcp:close/1` |
| peername/1, sockname/1 | ✅ | IPv4 tuples; `{error, enotconn}` for a listener's peer |
| getopts/2   | ✅      | Reads `active`, `packet`, `nodelay`, `keepalive`, `reuseaddr`, `reuseport`, `dontroute`, `broadcast`, `sndbuf`, `recbuf`, `linger`, `ttl`, `keepcnt`, `keepintvl`, `send_timeout`, `exit_on_close`, and the stored values of `show_econnreset`, `read_ahead` and `high_msgq_watermark`; the last three do not change reset delivery, read-ahead or queue limits. The OS may omit a kernel option it cannot read; `mode`, `buffer` (9216) and the other options this runtime does not model answer OTP's defaults, and `read_packets`, a UDP option, is left out, as in OTP. `setopts/2` and the listen and connect options apply `nodelay`, `keepalive`, `sndbuf`, `recbuf`, `reuseaddr`, `reuseport`, `dontroute`, `broadcast`, `ttl`, `keepcnt`, `keepintvl`, `send_timeout` and `exit_on_close` where supported. On Windows, `reuseport` records the flag for readback, not port sharing. `setopts/2`, `listen/2` and `connect/3,4` pass the low 32 bits of `tos` to the IPv4 stack, which also supplies the accepted socket’s inherited value. `getopts/2` reads it where the OS supports it. A `send_timeout` other than `infinity` or a non-negative integer, or an `exit_on_close` other than a boolean, is `{error, einval}` from `setopts/2` and `badarg` from `listen` and `connect`, as in OTP; accepted sockets inherit their listener's values. `linger` can be read with `getopts/2` but is not applied. After `exit_on_close` closes a passive socket, as in OTP, `getopts/2` leaves out the kernel options, `setopts/2` sets the others, refuses `tos` and `ttl` and on an active mode sends `{tcp_closed, Socket}` once, `sockname/1` and `inet:port/1` answer `{error, ebadf}`, `peername/1`, `shutdown/2` and `unrecv/2` answer `{error, enotconn}`, and `send/2` answers `{error, closed}` once, then `{error, enotconn}`. Listeners start with `reuseaddr` on, unlike BEAM, except on Windows, where Nera never enables it because it would let another process take a port in use |
| getstat/1,2 | ✅      | `recv_oct`, `recv_cnt`, `send_oct`, `send_cnt` are totals of bytes and of operating-system reads and writes, not of `recv` and `send` calls; `recv_max`, `recv_dvi`, `send_max` and `send_pend` are 0. Each total counts what the system delivered or accepted, once, in active and passive mode on every platform; data pushed back with `unrecv` is not counted again, unlike BEAM. A socket `exit_on_close` left unconnected keeps the totals it had, as in OTP |
| getaddr/2, getaddrs/2, gethostbyname/1,2,3 | ✅ | IPv4 only, through the system resolver; `inet6` answers `nxdomain` except for an address literal. The `gethostbyname/3` timeout bounds the caller's wait: at the deadline it returns `{error, timeout}`, a lookup still queued then is not started, and one already running finishes unseen. With `infinity` the lookup runs in the caller |
| parse_address/1 and the strict and IPv4/IPv6 forms, ntoa/1, is_ipv4_address/1, is_ipv6_address/1 | ✅ | Matches OTP, including strict parsing and IPv4 text mapped into IPv6. A zone starting with `0` and digits (`fe80::1%07`) is the scope id in the second word, which `ntoa/1` writes back; any other zone name is accepted and dropped. A zone on an address whose second word is not 0 is `einval` |
| gethostname/0, getifaddrs/0 | ✅ | `getifaddrs` is implemented only on Unix and Windows. It lists what OTP 29 lists: each interface's flags, its IPv4 and IPv6 addresses with their netmasks, broadcast or point-to-point peer addresses, and its hardware address last. As in OTP, an interface that is up is also `running` on Unix. On Windows, as in OTP, an interface has the name Windows gives it, such as `\DEVICE\TCPIP_{...}`, flags made up from its type and status, each address with the netmask of the shortest prefix holding it, and on Ethernet a broadcast address made from that prefix |
| format_error/1, start_timer/1, stop_timer/1, timeout/1, tcp_module/1,2 | ✅ | Timers are real: `start_timer/1` returns a reference that delivers `{timeout, Timer, inet}`, `timeout/1` the time left, `stop_timer/1` cancels and flushes a delivered timeout. `tcp_module` returns `{Module, RemainingOptions}`: an explicit `{tcp_module, M}` or family option wins, else the last `{ip, A}` or `{ifaddr, A}` decides, else the address argument; an IPv6 socket-address map selects `inet6_tcp` |
| getfd/1     | ⚠️      | `{error, enotsup}`: sockets have no file descriptor to give |

### gen_udp module

| Function | Status | Notes |
|----------|--------|-------|
| open/1,2, close/1, connect/3, controlling_process/2, recv/2,3, send/2,4 | ✅ | Passive only, IPv4; `{active, true}` and `{active, once}` answer `{error, einval}`. Without an `active` option the socket is passive, not active as on BEAM. Sockets are nonblocking. An idle `recv` or a backpressured `send` parks in one shared readiness thread (a level-triggered `poll` on Unix, `WSAPoll` on Windows): it holds no worker, runs no timer, wakes when a datagram arrives and stops when the process is killed or the socket is closed. A target with no descriptor poll retries every 1 to 10 ms instead; a readiness thread that cannot start or poll answers `{error, eio}` |

### inet_db, inet_res, net, zlib

| Function | Status | Notes |
|----------|--------|-------|
| inet_db:add_ns/1, gethostname/0, res_option/1 | ✅ | Settings only; lookups use the system resolver |
| inet_res:getbyname/2,3 | ✅ | The timeout of `getbyname/3` bounds the caller's wait as for `gethostbyname/3`, and is checked (`badarg`) for every type. Type `a` only, through the system resolver (BEAM asks DNS and skips `/etc/hosts`) |
| inet_res:nnslookup/5 | ⚠️ | `{error, enotsup}`: Nera has no DNS client |
| net:getaddrinfo/2 | ✅ | IPv4 only. A numeric or omitted service gives one `any`/`ip` result per address on Windows, and `dgram`/`udp` and `stream`/`tcp` results elsewhere. A name is looked up per protocol in the system's service list and gives only the protocols it has. Named services are not resolved on Windows (`{error, service}`) |
| zlib:compress/1, gzip/1 | ✅ | |

Socket handles are plain integers (GC-safe). Blocking I/O operations are
dispatched to an async I/O thread pool so scheduler threads stay free for
CPU-bound process reductions. Active-mode sockets (`{active, once}`) deliver
`{tcp, Socket, Data}` messages to the controlling process. In `{packet, line}`
mode each complete line keeps its `"\r\n"` or `"\n"`, as on BEAM. Passive
`gen_tcp:recv/2,3` with length zero returns one complete line at a time.
A timeout preserves any incomplete line for the next receive; a passive
line read discards an unfinished tail at peer close. On Unix reactor and
Windows MSVC builds, the start of a line read in active mode begins the next
line delivered, whether the socket is re-armed or read passively. Lines longer than
300,000 bytes including the terminator return `{error, emsgsize}` rather
than a truncated line. Switch to raw mode to recover the buffered bytes.
On both backends, an active line socket sends `{tcp_closed, Socket}` at peer
close without also delivering an unterminated tail. Closing a listener or a
passive socket wakes waiting operations with `{error, closed}`. See the
[Windows backend limits](docs/WINDOWS_CROSS_COMPILE.md#emit-windows-objects-from-macos-or-linux)
for how waiting Windows TCP operations are served.
On the mio reactor path, queued and in-flight registration commands keep the
scheduler alive until registration completes or fails. This includes active
TCP registration before any readiness event exists. Locally closing a Mio
TCP socket wakes a pending exact-length receive or backpressured send with
`{error, closed}` without waiting for the peer to close. A passive receive
waiting there returns `{error, eintr}` when another `gen_tcp:recv` on the same
socket takes its place; the bytes it had read stay on the socket, ahead of
later data, for the next receive.
OTP refuses the newer receive with `{error, ealready}` instead. A newer
receive that comes while the earlier one is reading waits for that read to
end without holding a scheduler thread: the earlier receive returns what the
read completed, or `{error, eintr}`, and the newer one reads next. With a zero
timeout, or one that has already ended, it returns `{error, timeout}` at once
instead and leaves a receive waiting there in its place. One whose timeout
ends while it waits returns `{error, timeout}` then, reading nothing, and
leaves the earlier receive reading. A local close while it waits returns
`{error, closed}`. A send that has to wait and a receive on the same
socket wait side by side, whichever came first, as on OTP: the receive gets
the peer's bytes at once while the send waits for the peer to read. A
`send_timeout` or a close answers each waiting send on its own, and the exit
of its process cancels it.

### file module

A filename is a binary, an atom, or a list of code points that may nest lists
and atoms, as in OTP 29. On Unix a binary is the name's bytes and need not be
UTF-8; on Windows it must be UTF-8. Anything else, and a name holding a NUL, is
`{error, badarg}`.

| Function       | Status | Notes                           |
|----------------|--------|---------------------------------|
| read_file/1    | ✅      | Returns `{ok, Binary}` or error |
| write_file/2   | ✅      | Writes binary data to file      |
| list_dir/1     | ✅      | Returns `{ok, Filenames}` or error, in no set order; leaves out names that are not UTF-8. |
| open/2, close/1, read/2, read_line/1, write/2, position/2, pread/2,3, pwrite/2,3, truncate/1, sync/1, datasync/1 | ✅ | Every open file is a raw file: `raw` is accepted and implied, and reads return a list unless `binary` is given. A file closes when its owner exits or a cancelled open completes. Another process using the handle gets `einval`; OTP rejects a non-owner too, with a different error. `read_line` drops a CR before the LF. `pwrite` never moves the file position; in append mode it writes at the offset on macOS and at the end on Linux, as `pwrite(2)` and BEAM do there; on Windows it answers `{error, enotsup}`, because the file has append access only. `sync` and `compressed` are rejected with `enotsup`; `delayed_write` and `read_ahead` are accepted and ignored |
| delete/1, rename/2, copy/2,3, make_dir/1, del_dir/1, make_symlink/2, read_link/1, get_cwd/0, set_cwd/1 | ✅ | Errors match BEAM's atoms, such as `eexist` for a non-empty directory. `copy` takes a name, `{Name, Modes}` or an open file for either end. On Windows `get_cwd` answers OTP's form of a path, a lower-case drive letter and forward slashes (`c:/Users`), as does `os:find_executable/1`; opening a directory is `eisdir` and `make_symlink` without the right to make links is `eperm`, as in OTP |
| read_file_info/1,2, read_link_info/1,2, write_file_info/2,3, change_mode/2, change_owner/2,3, change_group/2 | ✅ | `#file_info{}` with POSIX times; `local` time uses the platform's offset, which is 0 on Windows |
| consult/1, script/1 | 🔶 | Literal terms only: atoms, numbers, strings, tuples, lists, maps and binaries. A variable or call is a `{error, {Line, erl_parse, _}}`; `script/1` returns the last term and does not evaluate |
| format_error/1, sendfile/5 | ✅ | `sendfile` reads and sends in chunks rather than calling the kernel's `sendfile`; the sink is a socket or a one-argument fun, and `chunk_size` is validated and capped at 128 MB |

### filelib module

| Function | Status | Notes |
|----------|--------|-------|
| wildcard/1,2 | ✅ | Project-owned Erlang stdlib; Unix paths. `*` and `?` only: `**`, `[...]`, `{...}` and `\` raise `{unsupported_wildcard, Pattern}`. `wildcard/2` takes a working directory. |
| is_file/1, is_dir/1, is_regular/1, file_size/1, find_file/2, ensure_dir/1 | ✅ | |
| fold_files/5 | ✅ | The regular expression is compiled and matched by `re`, so it accepts the syntax `re` documents; only regular files are visited |

### lists module

Hot-path functions as Rust FFI BIFs, higher-order
functions as compiled Erlang in `erlang/stdlib/lists.erl`.

| Function          | Status | Notes               |
|-------------------|--------|---------------------|
| reverse/1,2       | ✅      | BIF                 |
| member/2          | ✅      | BIF; exact (`=:=`) equality, including integer/float and signed-zero distinctions |
| keyfind/3         | ✅      | BIF; `badarg` unless the position is an integer from 1 to 2^59 - 1, as on 64-bit BEAM, and for a non-list or an improper tail reached before a match |
| keymember/3       | ✅      | BIF; same argument checks as keyfind/3 |
| keysearch/3       | ✅      | BIF; same argument checks as keyfind/3 |
| append/1          | ✅      | BIF                 |
| join/2            | ✅      | Erlang stdlib; preserves separator terms |
| prefix/2          | ✅      | Erlang stdlib; exact element equality and OTP's short-circuiting on improper lists |
| suffix/2          | ✅      | Exact suffix equality, including nested integer/float distinctions |
| last/1            | ✅      | BIF                 |
| nth/2             | ✅      | BIF                 |
| sublist/2         | ✅      | Erlang stdlib; bounded prefix, truncates at end of list |
| map/2             | ✅      | Erlang stdlib       |
| filter/2          | ✅      | Erlang stdlib       |
| foldl/3           | ✅      | Erlang stdlib       |
| foldr/3           | ✅      | Erlang stdlib       |
| sort/1,2          | ✅      | Erlang stdlib; stable: equal elements keep input order, including numeric-equal ones |
| foreach/2         | ✅      | Erlang stdlib       |
| flatten/1,2       | ✅      | Erlang stdlib       |
| zip/2             | ✅      | Erlang stdlib       |
| zipwith/3, zipwith3/4 | ✅   | Apply a function to corresponding elements; mismatched lengths raise `function_clause` |
| unzip/1           | ✅      | Erlang stdlib       |
| seq/2,3           | ✅      | Erlang stdlib       |
| any/2             | ✅      | Erlang stdlib       |
| all/2             | ✅      | Erlang stdlib       |
| takewhile/2       | ✅      | Erlang stdlib       |
| dropwhile/2       | ✅      | Erlang stdlib       |
| partition/2       | ✅      | Erlang stdlib       |
| duplicate/2       | ✅      | Erlang stdlib       |
| keytake/3         | ✅      | Erlang stdlib; first match, numeric equality, preserves order |
| keydelete/3       | ✅      | Erlang stdlib; first match, numeric (`==`) equality |
| keyreplace/4      | ✅      | Erlang stdlib; first match, numeric (`==`) equality; tuple replacement only (`function_clause`) |
| keystore/4        | ✅      | Erlang stdlib; numeric (`==`) equality, replaces first match or appends; tuple replacement only (`function_clause`) |
| keysort/2         | ✅      | Erlang stdlib; stable ascending order by the Nth tuple element, including numeric-equal keys |
| ukeysort/2        | ✅      | Erlang stdlib; keysort/2 keeping the first of the tuples whose keys compare equal (`==`) |
| usort/1,2         | ✅      | Erlang stdlib; keeps the first of equal elements: `==` for usort/1, `Fun(A, B)` and `Fun(B, A)` both true for usort/2 |
| merge/2,3         | ✅      | Erlang stdlib; of equal elements, the first list's come first |
| keymerge/3        | ✅      | Erlang stdlib; of equal keys, the first list's tuples come first |
| max/1             | ✅      | Erlang stdlib       |
| min/1             | ✅      | Erlang stdlib       |
| sum/1             | ✅      | Erlang stdlib       |
| subtract/2        | ✅      | Erlang stdlib       |
| delete/2          | ✅      | Erlang stdlib; removes the first exact match |

### math module

| Function | Status | Notes |
| --- | --- | --- |
| sqrt/1 | ✅ | Rust runtime BIF; nonnegative numbers to float, preserves negative zero; direct/dynamic/remote-fun calls |
| exp/1 | ✅ | Rust runtime BIF; overflow raises `badarith` |
| log/1 | ✅ | Rust runtime BIF; zero and negative numbers raise `badarith` |
| log10/1 | ✅ | Rust runtime BIF; zero and negative numbers raise `badarith` |
| pow/2 | ✅ | Rust runtime BIF; both arguments as floats; overflow, a complex result and zero to a negative power raise `badarith` |

Nonnumbers raise `badarg`. Numbers outside the float range, and results that
are not finite real numbers (such as a negative number's square root), raise
`badarith`. This does not imply other `math` APIs are supported.

### string module

| Function | Status | Notes |
|----------|--------|-------|
| trim/3 | ✅ | Unicode grapheme trimming, `leading`/`trailing`/`both`; binaries stay binary, trimmed list/mixed chardata may be flattened to codepoints. Uses Unicode 17 segmentation. Malformed UTF-8 is rejected eagerly, unlike some OTP fast paths. |
| lowercase/1 | ✅ | Full Unicode mapping per codepoint, no context rules (final sigma stays σ), as OTP. Unchanged binaries and flat codepoint lists are returned as given; other changed or nested chardata becomes a flat codepoint list. `{badarg, Rest}` for bad UTF-8 or non-chardata. |
| slice/3 | ✅ | Grapheme slice; binaries stay binary. Lists and mixed chardata are decoded eagerly and return flat codepoint lists (OTP decodes lazily and may return the original tail structure). Binary input mirrors OTP's lazy handling of invalid UTF-8. |

### filename module

| Function | Status | Notes |
|----------|--------|-------|
| basename/1 | ✅ | Final path component; Unix semantics. Binary in gives binary; atoms and nested lists give a list. |
| extension/1 | ✅ | Project-owned Erlang stdlib; Unix semantics (`/` separator, no Windows backslash handling). Binary in gives binary; atoms and nested lists give a list. |
| flatten/1 | ✅ | Atoms and nested lists become one flat character list; a binary is returned unchanged, and binaries inside a list are kept. |


### json module

| Function | Status | Notes |
|----------|--------|-------|
| decode/1,3 | ✅ | Project-owned Erlang stdlib with OTP's values, decoder callbacks and error reasons. Stack traces carry no `error_info`. |

Encoding and the streaming `decode_start/3` and `decode_continue/2` are not
available.

### binary module

| Function  | Status | Notes                        |
|-----------|--------|------------------------------|
| split/2   | ✅      | BIF; binary or nonempty list of nonempty binaries, earliest then longest match |
| split/3   | ✅      | BIF, same patterns; `global`, `trim`, `trim_all` and `{scope, {Start, Length}}` (negative lengths included); invalid options/scopes and partial-byte subjects raise badarg |
| part/3    | ✅      | BIF, sub-binary extraction   |
| at/2      | ✅      | Byte at a zero-based position; bitstrings with a partial last byte raise `badarg` |
| last/1    | ✅      | Final byte; rejects empty binaries and non-byte-aligned bitstrings |
| longest_common_prefix/1 | ✅ | Byte count for a nonempty proper list of binaries; validates all elements, including after an empty prefix |
| match/2   | ✅      | Binary or nonempty list of nonempty binaries; earliest, then longest match. Compiled patterns are not supported (`compile_pattern/1` is unavailable). |
| match/3   | ✅      | As match/2 with the `{scope, {Start, Length}}` option, negative lengths included; offsets relative to the whole subject; unknown options and out-of-range scopes raise badarg |
| copy/1,2  | ✅      | /2 repeats N times; bitstrings with a partial last byte raise `badarg` |
| referenced_byte_size/1 | ✅ | Reports retained binary backing size; direct Thoas copy/sharing scenarios validated |

### rand module

OTP 29's `rand` module, ported to compiled Erlang in `erlang/stdlib/rand.erl`.
Every OTP algorithm is available (`exsss`, the default, `exro928ss`, `exrop`,
`exs1024s`, `exsp`, and the older `exs64`, `exsplus`, `exs1024`), and a seed
gives the same numbers, states and errors as on OTP 29.

| Function | Status | Notes |
|----------|--------|-------|
| seed/1,2, seed_s/1,2 | ✅ | Integer, `{A1, A2, A3}` and list seeds, `default`, and seeding from an exported or full state |
| export_seed/0, export_seed_s/1 | ✅ | |
| uniform/0,1, uniform_s/1,2 | ✅ | Integer ranges of any size, bignums included; other ranges raise function_clause |
| uniform_real/0, uniform_real_s/1 | ✅ | |
| bytes/1, bytes_s/2 | ✅ | |
| normal/0,2, normal_s/1,3 | ✅ | Slower than on BEAM: each draw rebuilds a 256-entry lookup table, because Nera has no constant literal storage |
| shuffle/1, shuffle_s/2 | ✅ | |
| jump/0,1 | ✅ | |
| mwc59 and splitmix64 utilities | ✅ | `mwc59/1`, `mwc59_value32/1`, `mwc59_value/1`, `mwc59_float/1`, `mwc59_seed/0,1`, `splitmix64_next/1`, `exsp_next/1`, `exsp_jump/1` |

Without a seed, the first draw in a process seeds the default algorithm from
the process, a unique integer and the time, as on OTP. The state lives in the
process dictionary under `rand_seed`.

### ets module

| Function             | Status | Notes                               |
|----------------------|--------|-------------------------------------|
| new/2                | ✅      | `set`, `ordered_set`, `bag`, `duplicate_bag`, `named_table`, `{keypos, N}`, `private`, `protected`, `public`, `{heir, Pid, GiftData}`, `{heir, none}`; returns the name for a `named_table`, otherwise an integer table identifier (BEAM returns a reference) |
| insert/2             | ✅      | Single or list of tuples            |
| lookup/2             | ✅      | Returns list of matching tuples     |
| delete/1             | ✅      | Delete table                        |
| delete/2             | ✅      | Delete by key                       |
| delete_all_objects/1 | ✅      |                                     |
| match_object/2       | ✅      | Simple pattern matching             |
| match/2              | Partial | Flat tuple patterns with exact values, wildcards and numeric bindings |
| select/2             | Partial | Guard-free clauses with flat tuple projections; no continuation |
| select_delete/2      | ✅      | Match spec for conditional delete   |
| select_replace/2     | 🔶      | Per-object atomic replacement with match-spec and contention limits |
| fun2ms/1             | 🔶      | Compile-time rewrite for common forms |
| setopts/2            | 🔶      | One heir option at a time; owner only |
| tab2file/2, file2tab/1 | 🔶    | Default disk-log format; ETF subset |
| tab2list/1           | ✅      |                                     |
| info/1,2             | ✅      | `size`, `name`, `type`, `keypos`, `protection`, `owner`, `heir`; `memory` in info/2 |
| whereis/1            | ✅      | Returns the integer table identifier for a registered name (BEAM returns a reference), or `undefined` when no table has that name |
| update_counter/3     | ✅      | Atomic counter increment (set/ordered_set only) |
| update_element/3     | ✅      | Update tuple element by position (set/ordered_set only) |
| give_away/3          | ✅      | Transfer table ownership to a different live local process; invalid recipients raise `badarg` without changing the owner |
| member/2             | ✅      |                                     |
| insert_new/2         | ✅      |                                     |
| first/1              | ✅      |                                     |
| next/2               | ✅      |                                     |
| last/1               | ✅      | Sorted order for ordered_set        |
| prev/2               | ✅      | Reverse iteration for ordered_set   |
| set                  | ✅      | Hash-based, one value per key       |
| ordered_set          | ✅      | BTreeMap with Erlang term ordering  |
| bag                  | ✅      | Multiple values per key, no exact duplicates |
| duplicate_bag        | ✅      | Multiple values per key, duplicates allowed  |

Tables follow OTP's access rules. The owner may read and write its table.
Another process may read a `protected` table, the default, and read or write a
`public` one. Refused operations, including `ets:give_away/3` by a non-owner,
raise `badarg`. Operations on a missing or deleted table also raise `badarg`,
except that `ets:info/1,2` and `ets:whereis/1` return `undefined` for missing
tables. An identifier from `ets:whereis/1` never points to a replacement table.
`ets:info/1,2` answer any process, and `ets:all/0` lists every table. As in
OTP, the last `private` or `public` option decides, and `protected` does not
undo an earlier one.

A live configured ETS heir inherits ownership and contents before the old
owner's exit signals, receiving `{'ETS-TRANSFER', Table, OldOwner, GiftData}`.
The legacy `{heir, Pid}` option transfers without a notification. Dead or
self heirs do not preserve a table on owner exit. `ets:setopts/2` changes one heir setting at a time; only the owner may call it.

### timer module

| Function      | Status | Notes                      |
|---------------|--------|----------------------------|
| sleep/1       | ✅      | Erlang stdlib              |
| send_after/2,3| ✅      | Erlang stdlib              |
| apply_after/4 | ✅      | Erlang stdlib              |
| tc/1,2,3      | ✅      | Erlang stdlib              |
| seconds/1     | ✅      | Erlang stdlib              |
| minutes/1     | ✅      | Erlang stdlib              |
| hours/1       | ✅      | Erlang stdlib              |
| hms/3         | ✅      | Erlang stdlib              |

### base64 module

| Function | Status | Notes |
|----------|--------|-------|
| encode/1 | ✅ | Standard alphabet and padding; delegates to the Rust-backed encode/2 |
| decode/1 | ✅ | Standard alphabet, padding required; delegates to the Rust-backed decode/2 |
| encode/2 | ✅ | Erlang stdlib; binary or flat byte list; standard/urlsafe mode, optional padding |
| decode/2 | ✅ | Binary result; standard/urlsafe mode; optional padding; ignores space, tab, CR and LF |

MIME decoding and string-returning APIs remain unavailable. Regression coverage
follows OTP 29.0.5 for valid byte input and the recorded malformed binary cases;
behavior for out-of-range/non-byte lists is not claimed to match OTP internals.

### uri_string module

| Function | Status | Notes |
|----------|--------|-------|
| parse/1 | ✅ | URI references to maps; binary/list components, authority, IPv6, query and fragment |
| normalize/1 | ✅ | Case, percent-encoding, dot segments and HTTP/HTTPS/FTP default ports |
| recompose/1 | ✅ | Maps to URI strings; component quoting and UTF-8 percent-encoding |
| resolve/3 | ✅ | RFC 3986 relative references; `[]` or `[return_map]` |

Scoped differential coverage against OTP 29.0.5 is recorded in the Cowlib
validation notes. Other uri_string APIs are unavailable; this is not a claim
of exhaustive OTP compatibility for malformed input or every URI scheme.

### calendar module

| Function | Status | Notes |
|----------|--------|-------|
| day_of_the_week/1 | ✅ | Erlang stdlib; Monday=1 through Sunday=7 |
| datetime_to_gregorian_seconds/1 | ✅ | Proleptic Gregorian calendar, epoch year 0 |
| gregorian_seconds_to_datetime/1 | ✅ | Negative seconds/years and large integers; OTP 29 semantics |
| universal_time/0 | ✅ | Erlang wrapper for the current UTC date/time |
| valid_date/1 | ✅ | Gregorian leap rules; `function_clause` unless a tuple of three integers |
| system_time_to_universal_time/2 | ✅ | Units `second`, `millisecond`, `microsecond`, `nanosecond`, `native` or a positive integer; floors; `badarg` otherwise |
| universal_time_to_system_time/1 | ✅ | Seconds since 1970-01-01 UTC |

### nera module (compiler intrinsics)

| Function        | Status | Notes                    |
|-----------------|--------|--------------------------|
| memory_stats/0  | ✅      | Runtime memory reporting |

### persistent_term module (OTP 21+)

Read-optimized global key-value storage. Values are deep-copied into shared
storage; reads use `parking_lot::RwLock` with a fast path for immediate keys
(atoms, small integers).

| Function      | Status | Notes                                     |
|---------------|--------|-------------------------------------------|
| put/2         | ✅      | Store any term; deep-copied to global heap |
| get/0         | ✅      | Enumerate stored keys and values             |
| get/1         | ✅      | Badarg if key not found                    |
| get/2         | ✅      | Returns default if key not found           |
| erase/1       | ✅      | Returns true                               |
| info/0        | ✅      | Returns #{count, memory}                   |

### counters module (OTP 22+)

Mutable integer counter arrays with lock-free atomic operations.
Raw pointer stored in reference term — zero-overhead access.

| Function      | Status | Notes                     |
|---------------|--------|---------------------------|
| new/2         | ✅      | Creates array, returns ref |
| get/2         | ✅      | 1-based index              |
| put/3         | ✅      |                            |
| add/3         | ✅      |                            |
| sub/3         | ✅      |                            |
| info/1        | ✅      | Returns #{size, memory}    |

### zlib module

Streaming deflate and inflate through `zlib:open/0` handles, implemented
natively with the pure-Rust `zlib-rs` (zlib-compatible output, no system zlib).
Covers the calls Cowlib's `cow_ws` and `cow_deflate` make. Streams belong to
the process that opened them until `set_controlling_process/2` hands them over;
other processes get `not_on_controlling_process`, as on OTP.

| Function                          | Status | Notes                                              |
|-----------------------------------|--------|----------------------------------------------------|
| open/0, close/1                   | ✅      | `close/1` frees the compression state              |
| deflateInit/2,6                   | ✅      | Window bits 8..15, -15..-8 (raw), 24..31 (gzip)    |
| deflate/2,3                       | ✅      | Flush: none, sync, full, finish                    |
| deflateReset/1, deflateEnd/1      | ✅      |                                                    |
| inflateInit/1,2                   | ✅      | Window bits 8..15 or -15..-8; gzip headers not yet |
| inflate/2, safeInflate/2          | ✅      | `safeInflate` stops after 16 KiB of output         |
| inflateReset/1, inflateEnd/1      | ✅      |                                                    |
| set_controlling_process/2         | ✅      |                                                    |
| compress/uncompress/gzip/zip, crc32, dictionaries | ❌ | Not implemented                          |

### atomics module (OTP 22+)

Atomic 64-bit integer arrays with CAS support. Same direct-pointer
optimization as counters — on par with BEAM performance.

| Function           | Status | Notes                              |
|--------------------|--------|------------------------------------|
| new/2              | ✅      | Options: [{signed, true\|false}]   |
| get/2              | ✅      | 1-based index                      |
| put/3              | ✅      |                                    |
| add/3              | ✅      |                                    |
| sub/3              | ✅      |                                    |
| add_get/3          | ✅      | Returns new value                  |
| sub_get/3          | ✅      | Returns new value                  |
| exchange/3         | ✅      | Returns old value                  |
| compare_exchange/4 | ✅      | ok on success, current val on fail |
| info/1             | ✅      | Returns #{size, max, min, memory}  |

### Other partial or unavailable stdlib modules

| Module      | Notes                                        |
|-------------|----------------------------------------------|
| erpc        | Local-node fun calls `call/2,3` only; finite timeouts run in a separate monitored process. Distributed RPC and module/function/arguments arities are not implemented. |
| string      | Nera-owned `string` module on codepoints (not grapheme clusters): the OTP 29 API plus the legacy list functions |
| math        | pi, sin, cos, etc. (sqrt, exp, log, log10 and pow are available) |
| os          | cmd, getenv, type, timestamp                 |
| re          | Regular expressions                          |
| crypto      | Cryptographic functions                      |
| proplists   | Property list operations, including `compact/1`, `delete/2`, `split/2` |
| ordsets      | Full OTP API |
| sets         | Map-backed sets with the OTP API |
| gb_trees     | AVL-backed; the term shape is opaque and differs from OTP |
| gb_sets      | Built on `gb_trees`; the term shape is opaque and differs from OTP |
| queue        | Double-ended queue                           |
| array        | Map-backed; the term shape is opaque and differs from OTP |
| dict / orddict | Map-backed `dict` and list-backed `orddict` with the OTP API |
| erl_anno     | Partial: `new/1` for line and line/column annotations |
| uri_string   | URI parsing and composition, with `quote/1`, `percent_decode/1`, `dissect_query/1` and `normalize/2` |

## OTP Behaviours

| Feature                       | Status | Notes                                  |
|-------------------------------|--------|----------------------------------------|
| gen_server                    | ✅      | start_link, call, cast, info, reply; calls to unregistered local names exit with `noproc`; missing names, timeouts and server exits before reply report the original call arguments; casts to unregistered local names return `ok` without sending; finite calls drop standard replies sent after alias revocation and leave no call-monitor `'DOWN'`; a stop reply follows `terminate/2`; `{error, Reason}` when init/1 fails, `ignore` when it ignores; a value a callback throws is its return value; a callback that raises, exits or returns an unknown value stops it through terminate/2 with OTP's reason, and abnormal termination is logged with the last message, state, reason, and call client information when available; `format_status/1,2` can redact termination reports; handle_info/2 is optional: without it a message is logged as a warning and dropped; callback actions support idle and custom-message timeouts, hibernation and `handle_continue/2`; malformed actions fail with `{bad_return_value, Return}`; custom timer deadlines outside the clock range fail with `badarg`; stops with its parent when it traps exits; the sys protocol (`sys:get_state/1,2`, `replace_state`, `get_status`, `suspend`, `resume`), `stop/1,3`, `send_request/2,4` with `receive_response`, `wait_response`, `check_response` and the `reqids_*` collection functions, `abcast/2,3` and `enter_loop/3,4,5`; `{global, _}` and `{via, _, _}` names, `code_change` and `hibernate_after` are not supported |
| supervisor (static)           | ✅      | one_for_one, one_for_all and rest_for_one; tuple and map child specs and map flags; `start_child/2`, `terminate_child/2`, `restart_child/2`, `delete_child/2`, `which_children/1` and `count_children/1`; start_link, restart logic with retries; OTP start results: `{error, Reason}` when init/1 fails, `failed_to_start_child`, `ignore`; stops with its parent and stops its children in reverse start order by their shutdown setting |
| supervisor (simple_one_for_one) | Partial | Tuple-form temporary template; start with extra arguments, enumerate, count and terminate by PID, and stop children concurrently on parent shutdown |
| application                   | ✅      | start/stop, app_name → app_name_app    |
| proc_lib                      | ✅      | spawn, spawn_link and spawn_opt variants, `start/3,4,5`, `start_link/3,4,5`, `start_monitor/3,4,5`, `init_ack`, `init_fail`, `hibernate/3`, `set_label/1`, `get_label/1`, `stop/1,3`, `initial_call/1`; start_link returns `{error, Reason}` to trapping callers when the child dies before acknowledgement; finite timeouts kill unacknowledged children and return `{error, timeout}`; a process that ends with `normal` or a shutdown reason is not reported as a crash; nodes other than the local one are not supported |
| error_logger                  | ✅      | info/error/warning with colored output |
| sys                           | ✅      | `get_state`, `replace_state`, `get_status`, `suspend`, `resume`, `terminate`, `handle_system_msg/6,7` for hand-written special processes; debug options are accepted but record nothing |
| gen_event                     | ✅      | start/start_link, add_handler, add_sup_handler, delete_handler, swap_handler, notify, sync_notify, call, which_handlers, stop; handler order, crash reports and `gen_event_EXIT` notices as on BEAM; the sys protocol |
| alarm_handler                 | ✅      | `set_alarm/1`, `clear_alarm/1`, `get_alarms/0`; the manager starts on first use |
| gen_statem                    | ✅      | start/start_link, call, cast, reply, stop; `state_functions` and `handle_event_function` with `state_enter`; reply, postpone, next_event, hibernate, event, state and generic timeouts; `stop_and_reply`; `change_callback_module`, `enter_loop`, `send_request` and `hibernate_after` are not supported |

The OTP modules are implemented as compiled Erlang in `erlang/stdlib/` and
automatically included with user code. They are sufficient to run real OTP
applications with supervision trees (validated with OneCached).

## Module System

| Feature                       | Status | Notes                                                 |
|-------------------------------|--------|-------------------------------------------------------|
| -module declaration           | ✅      |                                                       |
| -export declaration           | ✅      |                                                       |
| Local function calls          | ✅      |                                                       |
| Auto-imported BIFs            | ✅      | BIFs marked auto-imported in the BIF table; explicit imports take precedence |
| Remote calls (M:F(Args))      | ✅      | Static resolution via BIF table                       |
| Dynamic apply (M:F/A)         | ✅      | Via runtime function table lookup                     |
| -define / -ifdef preprocessor | ✅      | Object-like/function-like macros, quoted names and arity overloads; argument grouping handles keyword blocks and distinguishes fun references |
| Macro argument text (`??Parameter`) | ✅ | Unexpanded argument tokens converted to a string; nested-header forwarding supported |
| -include                      | ✅      | Include search paths                                  |
| -include_lib                  | ✅      | Resolves via app registry (OTP + deps + project apps), including nested headers |
| -record declaration           | ✅      | Desugared to tuples at IR level                       |
| Multi-module compilation      | ✅      | Direct cross-module linking                           |
| -if constant conditions      | Partial | Integer-literal comparisons and boolean operators, including macro expansion; `-elif` follows OTP's first-true-branch rule; unsupported guards remain unsupported |
| ?OTP_RELEASE                 | ✅      | Major release from the selected external OTP installation's `releases/start_erl.data`; undefined when unavailable |
| Parse transforms              | 🔶     | Nera applies EUnit's `eunit_autoexport`, PropEr's `vararg` and `proper_transformer`, fast_xml's `fxml_gen_pt`, ejabberd's `ejabberd_sql_pt` and `ms_transform` itself; other transforms need the explicit BEAM preparation helper, so BEAM is required at build time only |
| ?MODULE / ?MODULE_STRING      | ✅      | Built-in preprocessor macros                          |
| ?LINE / ?FILE                 | ✅      | Built-in preprocessor macros                          |
| ?FUNCTION_NAME / ?FUNCTION_ARITY | ✅   | OTP 19+ macros                                        |
| -import declaration           | ✅      | Explicit module/function/arity resolution for ordinary and tail calls; see rules below |
| -compile                      | 🔶     | `export_all`, `no_auto_import` and the parse transforms Nera applies; other options are ignored |
| -on_load / -vsn               | 🔶     | Parsed but silently ignored                           |
| -type / -spec declarations    | 🔶     | Parsed, including `0 .. N` in integer ranges and `-spec(f() -> T).`; no static type checking |
| -behaviour / -callback        | ✅      | Parsed; callback validation for OTP behaviours        |

`-compile(export_all)` exports every function of the module, with or without
an `-export` list, as on BEAM. Other modules can call these functions directly,
through `apply/3` or a remote fun, and spawn them with `spawn/3`.

An explicit `-import(Module, [Name/Arity])` makes that signature available
without a module qualifier. Duplicate imports and conflicts with local function
definitions are rejected. Imported functions from modules other than `erlang`
cannot be used as guard BIFs. Imports do not enable arbitrary `-compile` options.

Nera runs no parse transform module. It reproduces the known transforms below
when a module names them in `-compile({parse_transform, Module})`, and ignores
any other transform:

- `eunit_autoexport` exports zero-arity `_test`/`_test_` functions with the
  default suffixes.
- `ejabberd_sql_pt` rewrites ejabberd's SQL marker calls, `sql__mark_/1` for
  queries, `sql_insert__mark_/1` for inserts and `sql_upsert__mark_/1` for
  upserts, into the code its transform generates for the pgsql and mysql
  backends. Query results are converted to their typed fields, list and
  timestamp parameters are rewritten, and LIKE escapes are expanded.
- `fxml_gen_pt` quotes the body of fast_xml's `ast__mark_/1` markers into the
  syntax tree terms OTP 29's generator builds, for expressions, patterns,
  guards, records, comprehensions, typed binary segments, map patterns and
  string prefix patterns such as `"xmlns:" ++ Prefix`.
- `ms_transform` rewrites the common `ets:fun2ms/1` forms; other match-spec
  syntax is not translated. See `docs/KNOWN_LIMITS.md`.
- PropEr's `vararg` expands each local `'MAKE_FUN'(Arity, Handler, Err)` call
  into a fun of arity 0 to 20 that passes its arguments to `Handler` as a list,
  or calls `Err()` past arity 20, as `proper_gen` needs.
- PropEr's `proper_transformer` exports zero-arity `prop_` functions. In the
  type argument of `?FORALL`, `?LET` and `?LETSHRINK`, a local call that names
  no function, import or auto-imported BIF of the module becomes a native
  type request. When building with PropEr's type server, Nera compiles the
  type forms and declarations into the executable for the server to resolve.
  Direct remote calls in a property type stay calls.

Custom transform options are not implemented. The formatter and editor
highlighting show the code as written; compilation and editor diagnostics see
the transformed code.
Native OTP EUnit now runs both Cowlib HTTP suites
([validation](tests/integration/cowlib/README.md#native-otp-eunit--2026-10-14)).
Thoas native framework execution has not been rerun in this validation. The Thoas test module compiles, but direct execution through
an external adapter now passes all 36 assertion bodies
([validation details](COMPATIBILITY.md#thoas-native-assertion-corrections--2026-10-11)).

## Concurrency & Processes

| Feature                            | Status | Notes                          |
|------------------------------------|--------|--------------------------------|
| Process spawning (spawn/1,3)       | ✅      | Closures and M:F/A             |
| Message send (!)                   | ✅      | Deep-copy, to PIDs, names and `{Name, Node}` |
| Message receive                    | ✅      | With pattern matching          |
| Receive with timeout (after)       | ✅      | Monotonic clock (NTP-safe)     |
| Process isolation (separate heaps) | ✅      |                                |
| Preemptive scheduling              | ✅      | 4000 reductions/slice          |
| Work-stealing scheduler            | ✅      | Multi-threaded                 |
| Back-edge yield checks             | ✅      | Prevents tight-loop starvation |
| self/0                             | ✅      |                                |
| Resume continuations               | ✅      | For receive-wait               |
| Process links                      | ✅      | Bi-directional                 |
| Process monitors                   | ✅      | With DOWN messages             |
| Registered processes               | ✅      | register/whereis/unregister    |
| Process dictionary                 | ✅      | put/get/erase/get_keys         |
| EXIT signals                       | ✅      | With trap_exit support         |
| Process hibernate                  | ✅      | Zero-heap suspend, MFA wake    |
| process_flag(fullsweep_after)      | ✅      | Control major GC frequency     |
| process_flag(max_heap_size)        | ✅      | Kill runaway processes         |
| spawn_opt/2,4                      | ✅      | link, monitor, heap options    |
| Async I/O pool                     | ✅      | Dedicated I/O thread pool      |
| Event-driven I/O (mio reactor)     | ✅      | epoll/kqueue for TCP sockets   |
| Supervision trees                  | ✅      | one_for_one strategy           |

## Memory Management

| Feature                       | Status | Notes                              |
|-------------------------------|--------|------------------------------------|
| Per-process heap (bumpalo)    | ✅      | Bump allocator                     |
| Generational GC               | ✅      | Young/old copying GC               |
| Adaptive GC threshold         | ✅      | 2× live data, min 256 KiB          |
| Idle heap compaction          | ✅      | Shrink on receive-wait             |
| fullsweep_after control       | ✅      | Configurable major GC frequency    |
| max_heap_size enforcement     | ✅      | Kill on exceed after GC            |
| Hibernate (zero heap)         | ✅      | Discard heap, wake via MFA         |
| Atom table limit              | ✅      | 1,048,576 atoms (matches BEAM)     |
| Deep copy for messages        | ✅      | With forwarding pointers           |
| Shared structure preservation | ✅      | In deep copy                       |
| Closure deep copy             | ✅      | Recursive env var copy in messages |
| Binary virtual heap           | ✅      | GC triggers on refc binary size    |
| ETS mmap region pool          | ✅      | Per-table mmap bump allocator      |
| Refc binaries (>64 bytes)     | ✅      | Arc-backed shared binaries         |
| Lock-free message passing     | ✅      | MPSC inbox via SegQueue            |

GC is triggered automatically after each process time-slice when the heap
exceeds its threshold. All roots are gathered (context, args, continuations,
mailbox, process dictionary) and the heap is compacted via copying collection.

Atoms are never garbage-collected (same as BEAM). The atom table is capped
at 1,048,576 entries; exceeding this panics with `system_limit`. Network
error reasons use pre-registered POSIX atoms (e.g. `eaddrinuse`, `econnreset`)
to avoid unbounded atom creation at runtime.

## Code Generation

| Feature                   | Status | Notes                            |
|---------------------------|--------|----------------------------------|
| Cranelift backend         | ✅      | AOT compilation to native binary |
| C-ABI FFI bridge          | ✅      | Runtime <-> compiled code        |
| True tail call opt (TCO)  | ✅      | All targets: local, cross-module, apply, closure |
| Pattern match compilation | ✅      | Maranget algorithm               |
| Reduction counting        | ✅      | For preemptive scheduling        |
| Multi-module linking      | ✅      | Direct cross-module calls        |
| Cross-compilation         | ✅      | Multi-arch via --target triple   |

### Tail-call traces

When a native `erlang` BIF or operator rejects its arguments in a tail
`apply/3` or computed MFA call, the stacktrace starts with the BIF and actual
arguments, then the Erlang call site and line. A tail call through an external
fun also reports the BIF and actual arguments first, including built-ins such as
`binary:part/3` and `maps:get/2`, but omits the function that called the fun.

## Compilation & Tooling

| Feature                    | Status | Notes                                     |
|----------------------------|--------|-------------------------------------------|
| --src directory scanning   | ✅      | Recursive .erl discovery                  |
| -I / --include paths       | ✅      | Repeatable; own app's include/ comes first |
| -D NAME[=VALUE] defines    | ✅      | Repeatable; also `defines` in nera.toml   |
| --deps-dir (OTP apps)      | ✅      | rebar3 dependency scanning                |
| nera init                  | ✅      | Initialize project in current directory   |
| nera deps get              | ✅      | Fetch hex.pm, git, and path dependencies  |
| nera deps add              | ✅      | Add hex dep to nera.toml and fetch        |
| .nera/deps/ auto-discovery | ✅      | Build picks up fetched deps automatically |
| --emit-ir                  | ✅      | Debug IR output                           |
| --emit-obj                 | ✅      | Object files only                         |
| -e entry point             | ✅      | module:function (default main:start)      |
| --target cross-compilation | ✅      | x86_64, aarch64, macOS/Linux/Windows      |
| --linker override          | ✅      | Custom toolchain support                  |
| nera test                  | ✅      | Built-in parallel test runner             |
| nera check                 | ✅      | Parse + IR + validate without codegen     |
| --no-stdlib                | ✅      | Disable stdlib auto-inclusion             |

### Explicit deferred remote calls and OTP EUnit

`[project] defer_undefined = true` in `nera.toml` permits unavailable remote
functions, external fun references and spawn targets to compile. They dispatch
at runtime and raise `error:undef` when invoked. The default remains strict;
undefined local functions and statically known private functions still fail
compilation. Recognized but unimplemented OTP auto-imports such as
`alias/0` and `spawn_link/2` also follow this
rule. Recognizing a signature does not implement that primitive.

`nera test` supports a generic `[test]` section with `framework = "eunit"`,
an explicit `modules` list and optional test `src` directories. It builds an
isolated entry with project sources/includes/resolved dependencies and executes
selected modules cumulatively; failures and timeouts fail the command.
`--list` and module patterns are supported; `-j` remains legacy-runner only.
See [project test configuration](tests/README.md#project-eunit-configuration).

OTP EUnit is an **external project dependency**, not a Nera stdlib replacement.
Its source and the selected OTP `gb_trees` module stay outside this repository.
`module_info/1` is generated for `exports` and `module`; `exports` lists every
function of a module compiled with `export_all`. Other items and
`module_info/0` are not provided. `fun_info/2` supports `module`, `name`, `arity`,
and `fun_info_mfa/1` returns those three values. Anonymous names belong to the
Nera compiler and need not match BEAM's generated names.

Additional scoped APIs used by EUnit:

- `group_leader/0,2`: live local process leaders and inheritance on spawn.
- `process_flag(priority, normal | low)`: stores the priority and uses a
  reduced (one eighth) reduction quantum for low priority. This is weighted
  scheduling, not OTP's complete priority queue policy; `high`/`max` are absent.
- `statistics(wall_clock)`: elapsed and previous-call milliseconds only.
- `proplists:get_all_values/2`, `dict:new/0,size/1,find/2,store/3,erase/2,
  from_list/1,to_list/1`; `sets:new/0,from_list/1,to_list/1,size/1,is_element/2,
  add_element/2,del_element/2,union/2,fold/3`, and now the rest of the `dict` and
  `sets` APIs. Dict/set representations are opaque maps.
- `unicode:characters_to_binary/1,2,3` and `characters_to_list/1,2`: chardata in
  `latin1`, `unicode`/`utf8`, `utf16`, `utf32` and `{utf16 | utf32, big | little}`,
  with `error` and `incomplete` results. Normalization and the other `unicode`
  APIs are not provided. In rare error results that split one character across
  nested binaries, the shape of the returned `Rest` can differ from OTP.

The Cowlib validation covers original functional assertions and controlled
EUnit success/failure, generator errors, exits, timeouts and process isolation.
It does not validate generic OTP/EUnit compatibility, captured test I/O,
remote nodes, peer/port helpers, or native PropEr generation/shrinking.

## Native PropEr (scoped)

With explicitly prepared external PropEr 1.5.0 and pinned OTP 27.3 `rand` and
`ordsets` dependencies, Nera runs real seeded generation, shrinking and
`proper:check/3` counterexample replay. Three seeds repeated cumulatively match
BEAM's complete integer/list/binary traces; minimized failures and adjacent
passing examples are checked. Cowlib's two original Base64url properties also
pass under native PropEr with seeded trials, false controls and an independent
encoding oracle. The original Cowlib date property also passes with native
generation, three date formats, exact field checks and false-control shrinking.
All 26 original Cowlib HTTP header properties also pass with seeded native
generation and false-control replays. Nera also builds the original PropEr
sources without BEAM preparation. All 32 of Cowlib 2.22.0's properties pass
natively, including `cow_iolists:prop_split_test/0` with `iolist()`. The type
server uses compiled type metadata for supported native types and aliases,
not BEAM abstract code. This is not full PropEr or Cowlib API compatibility.
See [scope and reproduction](tests/integration/proper/README.md).

## Compiler Diagnostics

| Feature                             | Status | Notes                               |
|-------------------------------------|--------|-------------------------------------|
| Line/column in errors               | ✅      | Via SourceMap                       |
| Source snippets in errors           | ✅      | With caret underlining              |
| Colored output (codespan-reporting) | ✅      | rustc-quality diagnostics           |
| Unused variable warnings            | ✅      | Respects `_`-prefix convention      |
| Unreachable clause warnings         | ✅      | Guardless catch-all detection       |
| Shadowed variable warnings          | ✅      | Nested scope detection              |
| Unused function warnings            | ✅      | Not exported and not called locally |
| Illegal map construction            | ✅      | `:=` in `#{}` flagged as error      |
| Exported variable warnings          | ✅      | Bound in all branches, used after   |
| Unused record warnings              | ✅      | Defined but never referenced        |
| Behaviour callback validation       | ✅      | Missing callbacks for OTP behaviours|
| Reserved keyword checks             | ✅      | All 27 Erlang reserved words        |
| Runtime error reporting             | ✅      | Process crash with class/reason     |
| Stack traces                        | ✅      | module:function/arity frames, 8 at most |

## Formatter (nera-fmt)

Style choices, including intentional departures from `erlfmt`.

**Grouping repair (2026-10-10):** the reproduced unary-parentheses defect is
fixed, with deterministic regressions and BEAM comparisons. See P0-2 in project
status for the scope and evidence; this inventory is not a guarantee of full
Erlang formatter equivalence.

**Syntax errors:** `nera fmt` (every mode, `--check` included) reports a
file's syntax errors, leaves it unchanged and exits 1. Forms that use a macro
are not checked, since they may parse only after preprocessing. Editor
formatting still formats the other forms of such a file. Formatting preserves
strict list generators (`<:-`) and unquoted record wildcard fields (`_ =`).

### Matches erlfmt

| Decision                                   | Notes                                  |
|--------------------------------------------|----------------------------------------|
| Hanging brackets for containers            | Tuples, lists, maps: `{`/`[`/`#{` and closing bracket on their own lines when the container breaks |
| One element per line on break              | "Consistent break" — no paragraph packing for data containers |
| One clause per line                        | `case`, `if`, `try`, function clauses never share a line |
| Short single-expr clause bodies flatten    | `ok -> 1;` stays on the arrow line when it fits under 100 cols |
| Multi-expr bodies always break after `->`  | Avoids half-flat/half-broken output    |
| 4-space indent, 100-col max width          | Defaults match erlfmt                  |

### Intentional departures from erlfmt

| Decision                                   | Rationale                              |
|--------------------------------------------|----------------------------------------|
| **Function call arguments use Fill (greedy packing)** | Call args are positional and semantically related to one signature, often short (atoms, vars, numbers). Fill packs them on as few lines as possible. erlfmt uses break-all everywhere; we think that explodes `gen_server:call(Name, Msg, Timeout)`-style calls unnecessarily the moment they tip past the width. **Rule: break-all for data containers, Fill for call arguments.** |

### Not yet supported

- `-define` bodies and macro call-site formatting
- "Last argument expansion" (funs or big containers as the last call arg staying inline with the call)
- Binary operator chains: pairwise recursion only — long `A andalso B andalso C` chains may indent unevenly

## Known Limitations

| Area                          | Notes                                                        |
|-------------------------------|--------------------------------------------------------------|
| Distribution / remote nodes   | No clustering; `node/0` returns stub atom                    |
| Ports                         | Process-port subset only; no port message protocol or driver interface |
| io input functions            | `io:read/1` is not supported; scanning is partial |

## Test Coverage

| Component                                             | Tests   |
|-------------------------------------------------------|---------|
| Syntax (lexer + parser + source_map + errors)         | 224     |
| IR (lowering + patterns + bif_table)                  | 245     |
| Codegen (code generation + linking)                   | 77      |
| Runtime (heap, GC, BIFs, terms, processes, scheduler) | 388     |
| CLI + dependency management                           | 246     |
| End-to-end (.erl compile + run)                       | 280     |
| **Total**                                             | **1459** |

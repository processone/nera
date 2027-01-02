# Project compatibility

Last evidence review: **2026-11-12**. This register summarizes results recorded
in this repository; the review date does not mean every project was retested.
It describes native compilation and execution. Passing `nera check`, fetching
a dependency, or using the editor tools does not establish runtime compatibility.

## Status definitions

- **Tested — scoped pass:** the recorded checks passed for the stated version,
  platform and workload. This is not a claim that the entire project works.
- **Not working yet:** a recorded attempt failed; the blocker and last observed
  result are linked. A later fix needs a rerun before changing this status.
- **Not tested:** no reproducible project-level result is recorded here.
  This is neither a success nor a known failure.
- **Historical — needs revalidation:** older execution results exist, but do
  not establish compatibility with the current compiler.

## Recorded results

| Project / version | Status | Last recorded validation | Scope, limits and evidence |
| --- | --- | --- | --- |
| **Thoas 1.2.1** (`7cdcec7e52b80d2869900893b2acf47199d84190`) | **Tested — scoped pass** | 2026-10-11; main `9b64f62`; fresh release; macOS arm64; OTP 29.0.5, Elixir 1.20.3 | Full ExUnit/StreamData: BEAM 338/338; Nera library through ETF 337/338. Only the copying test fails because transport copies binaries; direct memory checks pass 4/4 on both engines. JSONTestSuite 318/318 and all six properties pass (100 trials each, seed 0); no skips/exclusions or transport failures. Corpus 80/80. [Current scope and reproduction](tests/integration/thoas/README.md#current-validation--main-2026-10-11), [evidence](tests/integration/thoas/main-validation-evidence.json). |
| **Thoas 1.2.1 — upstream assertion bodies** (same pinned commit) | **Tested — scoped pass** | 2026-10-11; main `9b64f62`; macOS arm64; OTP 29.0.5 | Original EUnit 36/36 on BEAM and all 36 assertion bodies directly in Nera via the external adapter. Native EUnit runner/autoexport remain unvalidated. PR 27 CI also passes the strict native assertion gate on Linux. [Consolidated results](tests/integration/thoas/README.md#current-validation--main-2026-10-11). |
| **Cowlib 2.22.0 — generated MIME tables** (`b92326f02df30dd62045d622a17f6ba52d96d53a`) | **Tested — scoped pass** (unchanged module, object emission, native link and all literal lookups) | Linux x86-64; Rust 1.100.0; Erlang/OTP 27.3.4.6 | Under a **6,800,000 KiB address-space limit**, with one code generation thread (`-j 1`), `cow_mimetypes` now compiles and links instead of aborting on allocation. All **1,009** literal lookups plus **8** path/fallback assertions pass on BEAM and Nera. Measured object-build peak RSS: **2,345,844 KiB**; the old compiler aborted at **5,142,956 KiB**. This does not establish full Cowlib suite or other-platform compatibility. [Reproduction and scope](tests/integration/cowlib/README.md#generated-mime-table-memory-regression). |
| **Cowlib 2.22.0 — structured-header / URI-template upstream EUnit** (`b92326f02df30dd62045d622a17f6ba52d96d53a`) | **Tested — scoped pass** (two original suites with their JSON fixtures) | 2026-12-08; main `44338a6` plus JSON decoding, file wildcards, directory listing, `filename:basename/1` and `math:log10/1`; macOS 27 arm64; Rust 1.100.0; OTP 29.1.3 / EUnit 2.11 | Original sources through project-configured `nera test`: **3,738/3,738** `cow_http_struct_hd` and **270/270** `cow_uri_template` on BEAM and natively, with EUnit framework controls passing on both; no skipped, removed or normalized assertions. Before these additions, native runs passed 40 and 0 before EUnit cancelled the generators. Fixtures, `base32` and `decimal` stay external at pinned commits. Not run by CI. [Results and reproduction](tests/integration/cowlib/README.md#structured-header--uri-template-upstream-eunit--2026-12-08). |
| **Cowlib 2.22.0 example project** (`examples/cowlib_demo`, from hex.pm) | **Tested — scoped pass** (85 calls over all 25 modules; not upstream suites) | 2026-11-12; Nera main `3b2abf2`; macOS arm64; Rust 1.99.0; OTP 29.1.2 | `nera deps get`, `nera check` (0 errors, 57 warnings on Cowlib) and `nera build` succeed. All 85 calls return natively with no exception, stable over 10 runs. Against OTP 29, 75 lines were byte-identical; 8 printed the same value differently (6 map key orders, 2 `'HTTP/1.1'` atoms printed unquoted); 2 differ only in byte order because Cowlib walks an atom-keyed map, and are equivalent when sorted. Since atoms print quoted as on OTP, 77 lines are byte-identical and only the 6 map orders and 2 byte orders remain (rerun on macOS arm64, OTP 29.1.2). [`scripts/test-cowlib-demo.py`](scripts/test-cowlib-demo.py) checks the sorted output against OTP 29 (2 known lines allowed); [`benchmarks/cowlib_bench.sh`](benchmarks/cowlib_bench.sh) times it on demand. Upstream EUnit suites other than cookie/date (next row) and PropEr properties were not rerun on 2.22.0. [Example and result](examples/cowlib_demo/README.md). |
| **Cowlib 2.22.0 — cow_cookie / cow_date upstream EUnit** (`b92326f02df30dd62045d622a17f6ba52d96d53a`) | **Tested — scoped pass** (two original functional suites and the seeded date property) | 2026-11-12; main `3b2abf2` plus the `filename:flatten/1` export, `~W`/`~P` depth fixes and three scheduler liveness fixes; macOS 27 arm64; Rust 1.99.0; OTP 29.1.2 / EUnit 2.11; PropEr 1.5.0 | Original suites through project-configured `nera test`: **157/157 cow_cookie** and **27/27 cow_date** on BEAM and natively, with EUnit framework controls passing on both; no skipped or normalized assertions. Native runs hung or exited early about once in 30 runs until the scheduler fixes; afterwards **1,200/1,200** consecutive native `cow_cookie` runs pass. The 2.20.0 Domain/HttpOnly failure no longer occurs in the suite, but the separate cookie probe still prints the attributes in another order than BEAM (`wire_equal` false). `prop_parse_date/0` passes **6,000/6,000** trials per engine with identical native and BEAM traces, once `rand:uniform/1` stopped being a built-in that `rand:seed/2` did not control. The Linux workflow runs both suites. [Results, fixes and reproduction](tests/integration/cowlib/README.md#cow_cookie--cow_date-upstream-eunit-on-cowlib-2220--2026-11-12). |
| **Cowlib 2.22.0 — cow_http2_machine upstream EUnit** (`b92326f02df30dd62045d622a17f6ba52d96d53a`) | **Tested — scoped pass** (one original functional suite) | 2026-12-08; macOS 27 arm64; Rust 1.100.0; OTP 29 / EUnit 2.11 | **36/36** on BEAM and native `nera test`. Native was **35/36** until `binary:first/1` was added. Not the other Cowlib suites, properties or platforms. [Results and reproduction](tests/integration/cowlib/README.md#cow_http2_machine-upstream-eunit-on-cowlib-2220--2026-12-08). |
| **Cowlib 2.22.0 — all PropEr properties from original sources** (same pin as the row above) | **Tested — scoped pass** (all 32 properties) | Linux x86-64; Rust 1.100.0; OTP 27.3.4.6; PropEr 1.5.0 | All 25 modules build with `TEST` defined against original PropEr sources, without BEAM preparation. Discovery by exported `prop_` functions as in erlang.mk, 100 tests per property: BEAM **32/32**, Nera **32/32**. `cow_iolists:prop_split_test/0` now resolves `iolist()` from compiled type forms. Before native type resolution it stopped on `erl_scan:string/1`; the other 31 passed. No seed-matched traces or shrinking. [Recorded verdicts](tests/integration/proper/native-type-results.md#cowlib-property-run), [reproduction](tests/integration/cowlib/README.md#all-proper-properties-from-original-sources--2026-12-08). |
| **Cowlib 2.20.0 — first four modules** (`c768a804565ff5b8178ed968a5921e469d6bd7b2`) | **Tested — scoped pass** (four named modules; not all Cowlib) | 2026-10-12; merged main `4f5a266`; fresh release; macOS arm64; OTP 29.0.5 | **122/122 differential cases pass:** qs 29/29, cookie 34/34, date 26/26, Base64url 33/33; no blocked or skipped cases. Existing Set-Cookie attribute-order normalization and two Max-Age time-window checks retained. The 122-case gate also passed on Linux in [PR #47 CI](https://github.com/processone/nera/actions/runs/38255964315), head `e76d893`. [Current evidence](tests/integration/cowlib/main-validation-evidence.json), [scope and reproduction](tests/integration/cowlib/README.md#current-validation--merged-main-2026-10-12). |
| **Cowlib cow_hpack upstream EUnit and native PropEr** (same pin) | **Tested — scoped pass** | 2026-10-19; main `c74fc02` plus five compatibility fixes; macOS 27 arm64; Rust 1.99.0; OTP 29.0.4 / EUnit 2.11; PropEr 1.5.0; pinned OTP 27.3 `rand`/`ordsets` | Original EUnit **74/74 on both engines**, no skipped or normalized cases. Both original string properties pass **6,000/6,000 each per engine**, three seeds repeated twice, with exact input/wire/decoded/verdict/shrink traces. **12** false controls and **24** seeded replays per engine pass. Five minimal blocker regressions fail before and pass after correction, including real full GC and integer/map heap-limit enforcement. Third-party sources stay external; CI stays paused. Final serial local gate: **391 passed, zero failed, two existing Onecached exclusions / 393** after the quiet-launch check; historical loaded TCP failures also reproduce on unchanged main and remain recorded. Scope excludes exhaustive API/protocol coverage, nondefault heap policies, unoptimized-compiler and other-platform execution, and the next HTTP/2 modules. [Results, fingerprints, limits and reproduction](tests/integration/cowlib/README.md#cow_hpack-campaign--2026-10-19). |
| **Cowlib cow_http2_machine upstream EUnit** (same pin) | **Tested — scoped pass** | 2026-10-19; merged main `9d0cbd8` (after HTTP/2) plus real message-timer cancellation; macOS 27 arm64; Rust 1.99.0; OTP 29.0.4 / EUnit 2.11 | Complete original suite **1/1 on BEAM and native Nera**, no skipped/normalized assertions; native EUnit controls pass. **No upstream PropEr properties exist** at this pin: trials, seeds and shrinking are not applicable. Covers termination and removal of queued timeout messages, not all 26 APIs, stream/flow-control or protocol behavior. `cancel_timer/2` was missing and `/1` a stub; both now really cancel registered message timers with async/info options. Two native/BEAM regressions, two deterministic runtime regressions and a racing-cancel check cover cancellation, cleanup and pending-work ownership. The race check observes a false result and pending ownership during publication, not a deterministic guarantee that cancellation blocks. Selection, dependency/helper and singular-summary regressions fail before and pass after correction; sources remain external and CI stays paused. [Inventory, results, fingerprints, limits and reproduction](tests/integration/cowlib/README.md#cow_http2_machine-upstream-eunit--2026-10-19). |
| **Cowlib cow_http2 upstream EUnit** (same pin) | **Tested — scoped pass** | 2026-10-19; merged main `522bf09` (after HPACK); unchanged compiler/runtime/stdlib; fresh release; macOS 27 arm64; Rust 1.99.0; OTP 29.0.4 / EUnit 2.11 | Original suite **3/3 on both engines** via real EUnit and project-configured native `nera test`, no blocked/skipped/normalized tests. Covers PING/WINDOW_UPDATE truncation, complete frames/remainders, and SETTINGS acknowledgement/stream rejection, not all 18 public APIs. **No upstream PropEr properties exist at this pin**; trials/seeds/shrinking are not applicable, not a property pass. General framework controls and the initial 20 mutations of actual engine readings pass; permanent completion tests now guard rejection without an external report (seven subcases fail with the old checks). Runner selection and duplicate-summary regressions fail before and pass after correction. At that revision, duration formatting differed because `io:format/2` ignored field width and precision, without affecting verdicts. The subsequent [I/O field regression](#io-field-formatting--2026-10-19) fixes the formatter; this historical campaign was not rerun. No runtime fix was needed for those verdicts and no third-party code is vendored. [Inventory, fingerprints, commands and limits](tests/integration/cowlib/README.md#cow_http2-upstream-eunit--2026-10-19). |
| **Cowlib Base64url with native PropEr** (same pin) | **Tested — scoped pass** | 2026-10-15; main `68247b9` (PR #98), unchanged compiler/runtime/stdlib; release; macOS arm64; OTP 29.0.5; PropEr 1.5.0; pinned OTP 27.3 `rand`/`ordsets` | Both original upstream properties pass **6,000/6,000 trials each per engine**, three seeds repeated twice cumulatively. Independent native generation, complete input/encoding/shrink traces matching BEAM, independent Base64url oracle; original RFC 7515 assertion passes. **12** false controls reduce to empty binary; **24** seeded false/original replays pass. **79** harness tests pass; previous native PropEr smoke/generation modes rerun. No third-party code vendored. Bounded macOS workload, not full Cowlib/PropEr or native date/HTTP property validation. [Evidence](tests/integration/cowlib/native-base64url-proper-evidence.json), [scope and reproduction](tests/integration/cowlib/README.md#cow_base64url-with-native-proper--2026-10-15). |
| **Cowlib Base64url upstream properties** (same pin) | **Tested — scoped pass** | 2026-10-12; merged main `4f5a266`; fresh release; macOS arm64; OTP 29.0.5; PropEr 1.5.0 | Both original predicates pass **1,563/1,563 inputs each** on BEAM/PropEr and cumulative/isolated Nera. RFC 7515 passes; four false-property controls are rejected. Encodings match an independent oracle. The GC and bound-variable matching fixes are merged. The Linux workflow now requires the property replay, including cumulative execution; it passed on Linux in [PR #48 CI](https://github.com/processone/nera/actions/runs/38267594628), head `299d008`. Native PropEr generation/shrinking is not validated. [Current evidence](tests/integration/cowlib/main-validation-evidence.json), [scope and reproduction](tests/integration/cowlib/README.md#current-validation--merged-main-2026-10-12). |
| **Cowlib cow_http1 / cow_http_te upstream EUnit** (same pin) | **Tested — scoped pass** | 2026-10-15; main `902702e` (PR #104) plus message/receive-timer liveness fixes; fresh release; macOS arm64; OTP 29.0.5 / EUnit 2.11 | Original suites **39/39 + 10/10** on BEAM and native `nera test`, no skipped/normalized assertions. EUnit positive/negative/timeout/isolation controls complete on both engines. Fix scheduler shutdown before pending `send_after` / `start_timer` deliveries; two minimal regressions fail before and pass after the fix, also pass on BEAM. Two deterministic receive-timer handoff regressions protect registration/expiration, single-wake accounting and untimed deadlock detection. Original fragmentation helpers preserved externally; no third-party source vendored. Release, Clippy, 1,994 Rust, 379 native Erlang and 85 harness tests pass (existing exclusions recorded). `cancel_timer/1` remains a stub; no full API/protocol, generic EUnit or other-platform claim. [Evidence](tests/integration/cowlib/http1-te-native-eunit-evidence.json), [scope/reproduction](tests/integration/cowlib/README.md#cow_http1--cow_http_te-upstream-eunit--2026-10-15). |
| **Cowlib HTTP modules** (same pin) | **Tested — scoped pass** (corpus; not full upstream suites) | 2026-10-14; main `9ebe3ff` (PR #82) plus generator-pattern fix; macOS arm64; OTP 29.0.5 | `cow_http`: **136/136 conformant** vs BEAM 136/136: 135 exact outcomes and the existing semantic pseudo-header prefix comparison, raw `wire_equal` false. The three HTTP/2 Content-Length cases now match exactly. `cow_http_hd`: 63/63 (12/68 public functions); core 122/122. All 321 corpus cases execute and conform under existing contracts, no blocked/skipped cases. Release, Clippy, 1,923 Rust tests, 340 native tests (2 Onecached skips) and 47 harness tests pass. Full upstream HTTP suites/properties and other platforms were not rerun. [Current evidence](tests/integration/cowlib/http2-content-length-evidence.json), [scope](tests/integration/cowlib/README.md#http2-content-length-filtering--2026-10-14). |
| **Cowlib cow_http_hd with native PropEr** (same pin) | **Tested — scoped pass** | 2026-10-15; main `211b1fb` (PR #101) plus `math:sqrt/1`; release; macOS arm64; OTP 29.0.5; PropEr 1.5.0; pinned OTP 27.3 `rand`/`ordsets` | All **26 original properties: 600/600 each per engine**, **15,600 total**, three seeds repeated twice, PropEr sizes 1–10. Independent native generation with original constraints; complete typed input/verdict/shrink traces match BEAM. **156** false controls and **312** seeded replays per engine pass; shrinking capped at 100 steps, no global-minimality claim. Missing `math:sqrt/1` fixed with type/domain/direct/dynamic/remote-fun regressions vs BEAM. No third-party source vendored. Finite workload, not full Cowlib/PropEr or cross-platform validation; previous EUnit evidence is separate. [Evidence](tests/integration/cowlib/native-http-hd-proper-evidence.json), [scope/reproduction](tests/integration/cowlib/README.md#cow_http_hd-with-native-proper--2026-10-15). |
| **Cowlib HTTP suites via native OTP EUnit** (same pin) | **Tested — scoped pass** | 2026-10-14; main `b772a55` plus native-EUnit and project-runner changes; fresh release; macOS arm64; OTP 29.0.5 / EUnit 2.11 | Original suites through project-configured `nera test`: BEAM and native Nera EUnit **102/102 cow_http**, **396/396 cow_http_hd**, with success/failure/generator/timeout/isolation controls. EUnit and OTP gb_trees are external dependencies; no Cowlib/OTP source is vendored. Explicit runtime-undef mode handles unused missing APIs; strict mode remains default. Scope excludes generic EUnit/OTP, captured I/O, distributed/port helpers, native PropEr, other platforms and Thoas framework reruns. [Project runner evidence](tests/integration/cowlib/project-eunit-evidence.json), [initial framework evidence](tests/integration/cowlib/native-eunit-evidence.json), [reproduction and limits](tests/integration/cowlib/README.md#project-configured-nera-test--2026-10-14). |
| **Cowlib HTTP upstream assertions and properties** (same pin) | **Tested — scoped pass** (external Nera adapters) | 2026-10-14; merged main `a40da33` (PR #84) plus macro-block argument fix; fresh release; macOS arm64; OTP 29.0.5; PropEr 1.5.0 | Original BEAM EUnit: `cow_http` **102/102**, `cow_http_hd` **396/396**; all **498** original assertions pass in Nera. All **26** header properties pass **100 shared seeded inputs each** (2,600/2,600) on both engines. Native copies retain original `?FORALL` calls: Nera now groups `begin … end` arguments, with no Python property-envelope splitting in macro mode. Native `eunit:test/2` and `proper:quickcheck/1` remain unavailable. Release, 1,925 Rust tests, Clippy, 341 native tests (2 Onecached skips) and 55 harness tests pass. No native framework, shrinking, cumulative/property generation, other-platform or full Cowlib claim. [Evidence](tests/integration/cowlib/macro-block-evidence.json), [scope](tests/integration/cowlib/README.md#macro-block-arguments-and-http-property-replay--2026-10-14). |
| **Cowlib cow_cookie via native EUnit** (same pin) | **Not working yet** (complete raw upstream functional suite) | 2026-10-14; merged main `c93eb65` (PR #88); fresh release; macOS arm64; OTP 29.0.5 / EUnit 2.11 | BEAM **54/54**, native project-configured `nera test` **53/54**, one failure, no skipped or blocked tests. Unchanged `setcookie_test_` requires Domain before HttpOnly; native map iteration emits the inverse order. Raw diagnostic confirms this; no normalization applied to the upstream suite. The separate semantic probe passes; this order difference is allowed by the checked maps/Cowlib contracts. The Max-Age test and framework controls pass. The earlier normalized corpus remains a separate contract. [Raw evidence](tests/integration/cowlib/cookie-date-native-eunit-evidence.json), [separate semantic evidence](tests/integration/cowlib/cookie-domain-semantic-evidence.json), [bilan and reproduction](tests/integration/cowlib/README.md#cookiedate-native-eunit-from-merged-main--2026-10-14). |
| **Cowlib Domain / HttpOnly semantic probe** (same pin) | **Tested — scoped pass** (one project-owned builder probe) | 2026-10-15; unchanged main `c93eb65` compiler/runtime; macOS arm64; OTP 29.0.5 / EUnit 2.11 | Existing `set_cookie_attributes` comparator: **1/1 semantic pass**, `wire_equal=false`. Name/value and exact attribute bytes match; only order is ignored and duplicates are rejected. Raw cookie EUnit remains **53/54**, raw validation exits 1, date remains 7/7. No runtime or upstream assertion change; 65 harness tests pass. [Evidence](tests/integration/cowlib/cookie-domain-semantic-evidence.json), [contract and scope](tests/integration/cowlib/README.md#domain--httponly-semantic-validation--2026-10-15). |
| **Cowlib cow_date with native PropEr** (same pin) | **Tested — scoped pass** | 2026-10-15; main `306f5fe` (PR #99), unchanged compiler/runtime/stdlib; release; macOS arm64; OTP 29.0.5; PropEr 1.5.0; pinned OTP 27.3 `rand`/`ordsets` | Original `prop_http_date/0` **6,000/6,000** on each engine, three seeds repeated twice cumulatively. Independent native generation retains the original three-format `oneof`; full input/parsed-date/shrink traces match BEAM and an independent wire/date-field oracle. Six false controls reach minimum date components; 12 seeded replays pass. Every upstream component value observed per format across the three streams; no exhaustive calendar/weekday claim. **83** harness tests and fresh native Base64url regression pass. Prior EUnit 7/7 is separate evidence. [Evidence](tests/integration/cowlib/native-date-proper-evidence.json), [reproduction and limits](tests/integration/cowlib/README.md#cow_date-with-native-proper--2026-10-15). |
| **Cowlib cow_date — upstream EUnit and property replay** (same pin) | **Tested — scoped pass** (functional suite and finite property instances) | 2026-10-15; merged main `49b9757` (PR #94); fresh release; macOS arm64; OTP 29.0.5 / EUnit 2.11; PropEr 1.5.0 | Original EUnit **7/7** on BEAM and native `nera test`. Original date property **3,000/3,000** on both engines, 1,000 seeded instances per original format generator, repeated generation byte-identical; parsed dates match exactly in cumulative execution. False-property controls rejected on both engines. All component values in upstream ranges observed, without exhaustive combination coverage. No native PropEr generation/shrinking or other-platform claim. Release and 69 harness tests pass. [Evidence](tests/integration/cowlib/date-property-evidence.json), [reproduction and scope](tests/integration/cowlib/README.md#cow_date-upstream-property-replay--2026-10-15). |
| **Cowlib cookie/date upstream suites** (same pin) | **Not working yet** (full upstream scope) | 2026-10-12; macOS arm64; OTP 29.0.5; main `bff545c`, integration candidate `c40c17d` | Historical main `bff545c`: BEAM cookie 54/54, date 7/7, PropEr 1,000 trials; all 61 native cases blocked by missing Cowlib support. Integration candidate (since merged into main): native cookie 53/54 (one unchanged assertion fails on attribute ordering), date 7/7; original assertions via external adapter, not native EUnit. PropEr remains BEAM-only. Candidate corpus passes cookie 34/34, date 26/26, qs 29/29. [Main and integration evidence](tests/integration/cowlib/README.md#main-integration-and-cookiedate-upstream-suites--2026-10-12). |
| **PropEr 1.5.0** (`5640d0715d4b346676267504d8e84398e2a29f75`) | **Tested — scoped pass** (native generation/shrinking probe) | 2026-10-15; main `4e14b65` plus `lists:sublist/2`; macOS arm64; build/reference OTP 29; pinned OTP 27.3 `rand` and `ordsets` | Real native generators/shrinkers: three seeds repeated twice, **600 composite trials**, **18 failing/shrinking quickchecks**, **36 counterexample/boundary replays** per engine. Complete generated/shrink traces match BEAM; integer/list/binary minima are 10, `[0,0,0]`, `<<0,0,0>>`. `lists:sublist/2` regression passes on both engines. Explicit BEAM build-time preparation and external dependencies were required; since 2026-12-08 the original sources build natively without preparation ([generated-function probe evidence](tests/integration/proper/native-transforms-evidence.json)), and this generation probe was not rerun that way. No full PropEr, native Cowlib property-suite or other-platform claim; OTP 28/29 `rand` still needs zipped generators. [Reproduction and limits](tests/integration/proper/README.md), [generation evidence](tests/integration/proper/generation-evidence.json), [initial bootstrap](tests/integration/proper/bootstrap-evidence.json). |
| **PropEr 1.5.0 — Erlang types in native properties** (`5640d0715d4b346676267504d8e84398e2a29f75`) | **Tested — scoped pass** | Linux x86-64; Rust 1.100.0; OTP 27.3.4.6 | From pristine sources, both engines agree on the message, macro and opaque-constructor properties and the deliberately false control. The native run reports `missing_constructor_specs` for an exported opaque with missing or incomplete constructor metadata instead of testing with a different generator. [Recorded verdicts](tests/integration/proper/native-type-results.md#proper-typed-message-run), [type syntax coverage and reproduction](tests/integration/proper/README.md#erlang-types-in-native-properties). |
| **Erlang library corpus — OTP coverage** (41 libraries at pinned commits) | **Not working yet** (static coverage only; 349 of 1,432 probed OTP calls missing) | 2027-01-02; release build of main `3adc57f9`; macOS arm64; OTP 29 | Fourteen libraries resolve fully, and none stops before the call check. Ejabberd reaches its call check with 158 missing calls, in tiers T, X and Y; fast_xml reaches unresolved generator tooling calls. [Current measurement](#otp-coverage--2027-01-02); [2027-01-01 measurement](#otp-coverage--2027-01-01); [2026-12-31 measurement](#otp-coverage--2026-12-31); [2026-12-27 baseline](#otp-coverage--2026-12-27). |
| **Cowboy 2.23.0** (`58363252df392d3b24fd680c01fd2994828a599f`) | **Tested — scoped pass** (plain-HTTP and HTTPS hello) | 2026-12-29; main `9c806f0d`; macOS 27 arm64; Rust 1.100.0; OTP 29.1.3 | Pinned Cowboy, Ranch and Cowlib build with deferred undefined calls; none of them is in `ssl`. Native Nera and BEAM both pass the hello, keep-alive, 404, concurrent-client and listener-stop checks on a plain-HTTP and an HTTPS listener at once, with TLS 1.2 and TLS 1.3 requests. HTTP/2, client certificates, production TLS, full upstream suites and other platforms remain unverified. [Pins, commands and scope](#cowboy-plain-http-and-https-hello--2026-12-29). |
| **Poolboy 1.5.2** (`29be47db8c2be38b18c908e43a80ebb7b9b6116b`) | **Tested — scoped pass** | 2026-12-14; macOS arm64; Rust 1.100.0; OTP 29.1.3 | The same pinned dependency and lifecycle fixture pass natively and on OTP. Covers checkout/checkin, capacity, overflow retirement, borrower exit, worker replacement and monitored shutdown. [Original errors, commands and limits](#poolboy-152-worker-lifecycle). |
| **OneCached** (upstream revision not pinned in the restart baseline) | **Historical — needs revalidation** | Historical performance runs; not revalidated in the 2026-10-10 restart baseline | Native execution and benchmarking are described in the [performance record](docs/ONECACHED_PERFORMANCE_PLAN.md). The [restart assessment](docs/PROJECT_STATUS.md) requires pinned sources, dependencies and reproducible build/start/stop commands; external-module tests remain skipped there. These results are not a current release gate. |

Dated Thoas sections below preserve historical evidence; the table above and
the integration README summary define the current verdict.

## Windows monitored stacktraces

**Tested — scoped pass:** Windows x86-64, Rust **1.100.0**, MSVC
**14.44.35207**, and Windows SDK **10.0.26100.0**. At `a0947a2`,
`raise_stacktrace_arguments` did not complete in 12 runs and
`tail_apply_badarg_stacktrace` completed in 11 of 12. The second fixture's
failure contained a corrupted binary argument in its `DOWN` stacktrace.
Compiled MFA spawns had kept pointers into the caller's heap.

With the child owning its arguments, both unchanged fixtures exited zero and
matched the complete stdout from Erlang/OTP **27.3.4.6** in 10 runs each with
the default scheduler count and 10 runs each with `NERA_SCHEDULERS=1`. This
covers the supplied arguments in a monitored `raise/3` and the rejected
operands and exact caller lines in tail `apply/3`. To smoke-test exit status
and completion markers from an x64 Visual Studio developer shell:

```powershell
cargo build --release --locked -p nera-runtime
cargo build --release --locked -p nera
./target/release/nera.exe test -j 1 --timeout 30 raise_stacktrace_arguments tail_apply_badarg_stacktrace
```

For the repeated stdout comparison, put the pinned OTP's `erlc` and `erl` on
`PATH` and run the already-built Nera compiler in the same shell. The comparison
joins captured stdout lines, ignoring only platform line endings. Expected child
crash diagnostics go to stderr and are not compared.

```powershell
$work = Join-Path ([IO.Path]::GetTempPath()) ([guid]::NewGuid().ToString())
$previous = $env:NERA_SCHEDULERS
New-Item -ItemType Directory $work | Out-Null
try {
    foreach ($fixture in @('raise_stacktrace_arguments', 'tail_apply_badarg_stacktrace')) {
        $source = "tests/$fixture.erl"
        erlc -o $work $source
        if ($LASTEXITCODE -ne 0) { throw "erlc failed: $fixture" }
        $expected = erl -noshell -kernel logger_level emergency -pa $work -eval "ok = ${fixture}:test(), halt()."
        if ($LASTEXITCODE -ne 0) { throw "BEAM failed: $fixture" }
        $exe = Join-Path $work "$fixture.exe"
        ./target/release/nera.exe build $source --entry "${fixture}:test" -o $exe
        if ($LASTEXITCODE -ne 0) { throw "Nera build failed: $fixture" }
        foreach ($schedulers in @($null, '1')) {
            $env:NERA_SCHEDULERS = $schedulers
            foreach ($run in 1..10) {
                $actual = & $exe
                if ($LASTEXITCODE -ne 0 -or ($actual -join "`n") -cne ($expected -join "`n")) {
                    throw "Nera output or exit status differs: $fixture run $run"
                }
            }
        }
    }
} finally {
    $env:NERA_SCHEDULERS = $previous
    Remove-Item -LiteralPath $work -Recurse -Force
}
```

This result does not qualify the full Windows suite or a release archive.

## Local path dependencies on Windows x64

**Tested — scoped pass:** Windows x64 (build 26300), NTFS, Rust 1.100.0
`x86_64-pc-windows-msvc`, MSVC 14.44.35207, and Windows SDK 10.0.26100.0.
The standard Windows account was not in the Administrators group, and
Developer Mode was off. The original resolver failed with Windows error 1314
when fetching a local dependency. With the fix, the fixture resolved a relative
path containing spaces, verified the junction, and linked and ran an app that
printed `loaded from the local library`. All ten consecutive runs passed, as
did the 39 dependency tests in the CLI crate.

```powershell
cargo build --release --locked -p nera-runtime
cargo build --release --locked -p nera
python scripts/test-windows-smoke.py target/release/nera.exe --path-dependency-only
cargo test --release --locked -p nera --bin nera deps::tests
```

This covers local drive paths on NTFS. It does not qualify network paths,
other filesystems, the full Windows workspace suite, or a release archive.

## Finite local gen_server call regression

**Tested — scoped pass:** on macOS arm64, the same
[`gen_server_stop_and_timeout.erl`](tests/gen_server_stop_and_timeout.erl)
fixture completes natively and on CI-pinned Erlang/OTP **29.0.5** (ERTS 17.0.5).
It checks reply and termination order, exact call exit contexts, a callback's
reply tag, unrelated mail, finite self-call rejection, and 100 forced late
replies with no stale messages or monitor records. An acknowledgement from
the server follows each attempted late send. Native checks separately exercise
both append-versus-revocation orders, active alias state and caller exit.

```sh
cargo build --release --locked -p nera-runtime
cargo build --release --locked -p nera
./target/release/nera test gen_server_stop_and_timeout -j 1 --timeout 30
NERA_SCHEDULERS=1 ./target/release/nera test gen_server_stop_and_timeout -j 1 --timeout 30
./target/release/nera test local_monitor_alias -j 1 --timeout 30
cargo test --locked -p nera-runtime --lib local_alias
python3 scripts/test-timed-call-poll.py
beam_dir=$(mktemp -d)
erlc -Wall -o "$beam_dir" tests/gen_server_stop_and_timeout.erl
erl -noshell -pa "$beam_dir" -eval 'ok = gen_server_stop_and_timeout:test(), halt().'
rm -rf "$beam_dir"
```

This does not establish support for standalone aliases, other monitor-alias
modes, distributed calls, priority aliases or asynchronous OTP request APIs.
The guarantee covers standard replies, not a send straight to the caller PID
or copies of a reply already admitted before revocation.

## Poolboy 1.5.2 worker lifecycle

Before the fix, macOS arm64 builds of Nera at `c5b89ee` and `35a89ea`
fetched Poolboy 1.5.2 successfully. Running `nera build -o poolboy_test`
then exited 1 without an executable: `ets:match/2`, `ets:select/2`,
`supervisor:start_child/2`, `supervisor:terminate_child/2` and
`supervisor:which_children/1` were unresolved. The old optional CI steps
could be green after that compile failure. After resolving the calls, the
first native link exposed a collision between the project probe worker and
Poolboy's `poolboy_worker` behaviour module. Only the probe worker was renamed.

On macOS arm64 the native compiler and OTP 29.1.3 ran the same pinned source and
printed identical lifecycle assertion output. The check observed `full` with
three workers checked out, an overflow worker's exit, a live replacement after
worker death, and all three workers exiting when their registered pool stopped.
See the [integration commands](tests/integration/poolboy/README.md#reproduce-the-comparison).
The full upstream EUnit and QuickCheck suites and native Windows were not run.
A local macOS pass does not establish a native Linux pass.

The new ETS queries accept flat tuple patterns with exact literals, wildcards,
repeated variables, and numeric binding order, or a whole-row wildcard.
Selection supports guard-free clauses with one result expression: a literal,
a binding, the row or bindings list, or a constructed flat tuple. Unsupported
specifications raise `badarg`; guards, nested patterns, arbitrary body
expressions and continuations are not implemented. Oversized variable numbers
are not part of the OTP compatibility claim. Existing ETS owner-exit and
heir transfers are unchanged. Unnamed table identifiers are integers rather
than references.

The new supervisor calls target one tuple-form `simple_one_for_one` template for
temporary children; they do not add static child management, permanent or
transient dynamic children, map child specs, or other restart strategies.
Explicit child termination waits for the specified PID to exit. Parent shutdown
signals all dynamic children before waiting, with the template's shutdown policy.

## Native Windows x64 TCP regression

On Windows x64 with Rust 1.100.0, MSVC 14.44.35207 and Windows SDK
10.0.26100.0, nine fixtures failed against the unchanged runtime at
`a0947a2bc169832e2061870492635b7d14218b67`. Killed acceptors exhausted the
blocking pool and timed out; closing a listener or a raw passive socket did
not wake its waiters. The active reader stopped after one packet in continuous
mode, could take bytes needed by the next passive receive, and could strand
bytes retained by a timed-out receive.

The same compiler linked the updated native runtime archive and passed all
nine contracts:

| Original fixtures | Observed result with the Windows runtime |
| --- | --- |
| `tcp_accept_close`, `tcp_accept_kill`, `tcp_recv_close` | Pending operations report `closed`; killed acceptors leave the listener usable. |
| `tcp_line_close`, `tcp_line_partial`, `tcp_line_terminator` | Lines keep their terminators and prefixes across mode changes. A complete line arrives before peer close; an unfinished tail does not. |
| `tcp_reactor`, `tcp_reactor_stress` | The public socket and mailbox assertions pass on the blocking backend; this does not exercise the Unix reactor. |
| `tcp_recv_timeout_active` | Both active modes recover all 16,384 retained raw bytes; retained whole and split lines arrive in order. |

Reproduce from an x64 Visual Studio developer shell:

```powershell
cargo test --locked -p nera-runtime --lib windows_passive_
cargo build --release --locked -p nera-runtime
cargo build --release --locked -p nera
python scripts/test-windows-smoke.py target/release/nera.exe
target/release/nera.exe test 'tcp_*' -j 1 --timeout 30
```

The runtime tests also check that the first zero-timeout passive raw read
can recover a prefix already received in active line mode and that receive
deadlines hold when another passive read owns the socket.

The smoke script printed every TCP completion marker. The `tcp_*` run passed
20 fixtures with no failures and one existing skip (`tcp_recv_fin`, run
separately by the Unix reactor gate). The four edited fixtures completed ten
consecutive executions apiece. The bounded blocking pool and per-socket active
reader threads were still Windows backend limits; this is not evidence for
reactor scalability, the full Windows suite, or a release ZIP.

### Idle passive TCP connections on Windows

With the same toolchain, a passive echo server (one acceptor, one
`gen_tcp:recv/2` per connection, `NERA_SCHEDULERS=4`) driven by an external
Python client stopped echoing at its fourth client, with three earlier
clients idle, on the runtime at `47239eaa15854da2b8d4b820aa17693230f54034`:
every waiting accept and receive held one of the four blocking pool workers.
With waiting passive accepts and receives parked on the readiness thread, the
same server held 1,000 idle loopback connections, echoed ten new clients with
them open (1.6 ms each) and echoed every idle client again.
`tests/tcp_idle_passive.erl` repeats the scenario in one program: on the old
runtime its third client gets no echo within 5 s, and with the change it
passed ten consecutive runs in 2.7 to 4.0 s.

### Waiting TCP sends and connects on Windows

`tests/tcp_parked_send_connect.erl` stalls sixteen senders on loopback sockets
whose peers do not read, and an echo server must then accept and echo a new
client. It then starts eight connects to a closed port, four to `127.0.0.1`
and four to `localhost`, which Windows refuses only after about two seconds of
retries, and the server must echo another client while they wait. On the
runtime before this change, every waiting send and connect held one of the
four blocking pool workers: the program stalled and reached its 25 s limit,
and its connect half run alone echoed the client only after five of the eight
connects had answered. With waiting sends and connects parked on the
readiness thread, the program passed ten consecutive runs, each peer reading
its sender's bytes whole and in order. The runtime tests for parked sends
(order, deadline, close) and parked connects (each address in turn, deadline)
also passed ten consecutive runs.

### Waiting TCP connects on Unix

The connect half of `tests/tcp_parked_send_connect.erl` also waits on Linux
and macOS: eight connects go to `127.0.0.2` on macOS, which drops them, or to
a listener whose queue is full on Linux, and must all have started before the
server echoes another client while they still wait. On macOS with the runtime
before this change, each waiting connect held one of the two blocking I/O
workers: the echo's own connect ran only once the first two connects reached
their 3 s deadline, by which time seven of the eight had answered, and the
program failed. With waiting connects parked on the reactor, it passed ten
consecutive runs on macOS. The runtime tests for parked connects (each address
in turn, an address that fails after the connect waited, deadline, exit) also
passed ten consecutive runs.

## Active TCP line close regression

`tests/tcp_line_close.erl` compares the Erlang mailbox messages when a peer
closes an active `{packet, line}` socket with an unterminated tail. It checks
that a preceding complete line still arrives with its terminator before
`tcp_closed`, and that a tail on its own produces only `tcp_closed`, including
when `{active, once}` is armed after the peer closes.

On Linux x86_64, the native Nera reactor delivered the tail as an extra
`tcp` message in all four cases before the fix. After the fix, the reactor
matched Erlang/OTP 27.3.4.6 with both the `inet` and `socket` backends:
`STATUS\r\n` followed by `tcp_closed` in the complete-line case, and only
`tcp_closed` in the three tail-only cases. Reproduce with a freshly built
Nera runtime and compiler (Rust 1.100.0) and the same fixture on BEAM:

```sh
./target/release/nera test tcp_line_close -j 1 --timeout 30
beam_dir=$(mktemp -d)
erlc -o "$beam_dir" tests/tcp_line_close.erl
for backend in inet socket; do
    erl -kernel inet_backend "$backend" -noshell -pa "$beam_dir" \
        -eval 'ok = tcp_line_close:test(), halt().'
done
rm -rf "$beam_dir"
```

Every successful run prints `tcp_line_close_ok` after checking all four
mailbox sequences. This does not establish non-reactor mailbox behavior,
passive line framing, or behavior when re-arming a still-open line socket
with an already-buffered prefix.

## Raw passive TCP peer FIN regression

`tests/tcp_recv_fin.erl` checks a zero-timeout raw poll after the peer sends a
clean FIN and `gen_tcp:recv(Socket, 0)` with a reader already waiting when the
peer sends FIN. A poll uses the same immediate-read path as `recv/2` without
racing asynchronous peer close into the waiting-reader path.

On Linux x86-64, at main `f6a97aeed39ccdb5f9dcd3a1fee57d4308a2015b`,
Nera returned `{error, econnaborted}` in both cases. With the fix, both
return `{error, closed}`, matching Erlang/OTP 27.3.4.6 (ERTS 15.2.7.4) with
both the `inet` and `socket` backends. Reproduce with Rust 1.100.0:

```sh
cargo build --release --locked -p nera-runtime
cargo build --release --locked -p nera
work=$(mktemp -d)
./target/release/nera build tests/tcp_recv_fin.erl -j 1 -o "$work/tcp_recv_fin" -e tcp_recv_fin:test
"$work/tcp_recv_fin"
erlc -Wall -o "$work" tests/tcp_recv_fin.erl
for backend in inet socket; do
    erl -kernel inet_backend "$backend" -noshell -pa "$work" \
        -eval 'ok = tcp_recv_fin:test(), halt().'
done
rm -rf "$work"
```

Compare the two receive results and the `tcp_recv_fin_ok` marker. The generic
native suite skips this fixture; the Linux and macOS end-to-end jobs run it
separately because it exercises the socket reactor. This comparison does not
establish reset parity, automatic socket cleanup, or behavior on platforms
without the reactor.

## Passive TCP line receive regression

`tests/tcp_recv_line.erl` checks `gen_tcp:recv/2,3` with length zero on a
passive `{packet, line}` socket. The unchanged native Linux x86_64 runtime
returned `STATUS\r\nQUIT\n\n` in one binary. On Erlang/OTP 27.3.4.6,
both `inet` and `socket` return three lines with their original terminators.
The fixture also checks that a partial line survives a poll and a finite
timeout, that a pending read completes when its line arrives, and that peer
and local close return `{error, closed}` rather than an unfinished line.

Reproduce with a freshly built runtime and compiler (Rust 1.100.0):

```sh
./target/release/nera test tcp_recv_line -j 1 --timeout 30
beam_dir=$(mktemp -d)
erlc -o "$beam_dir" tests/tcp_recv_line.erl
for backend in inet socket; do
    erl -kernel inet_backend "$backend" -noshell -pa "$beam_dir" \
        -eval 'ok = tcp_recv_line:test(), halt().'
done
rm -rf "$beam_dir"
```

Compare the printed receive results and the final `tcp_recv_line_ok` marker.
This comparison does not cover bytes already read in active mode or positive
lengths. Both BEAM backends reject a positive length with `{error, einval}`
in line mode; Nera still requests an exact byte count.

`./target/release/nera test tcp_recv_line_limit -j 1 --timeout 30` checks
Nera's separate size policy: a 300,000-byte line succeeds and a 300,001-byte
unfinished line returns `{error, emsgsize}` without delivery. Switching to
raw mode can recover the original bytes. BEAM's `inet` and `socket`
backends already differ on large lines, so this is not a BEAM comparison.

## Active TCP partial line regression

`tests/tcp_line_partial.erl` checks bytes of a line that an active
`{packet, line}` socket read before the line ended. On macOS arm64 with
Erlang/OTP 29.1.2, both the `inet` and `socket` backends deliver
`<<"abcdef\n">>` when `abc` was read actively, the socket was set
`{active, false}`, and `def\n` arrived later: after re-arming with
`{active, once}` and from a passive `gen_tcp:recv(Socket, 0)` alike.
The unchanged native runtime returned `<<"def\n">>` in both cases, and the
missing `abc` began the next line delivered. After `{packet, raw}`, BEAM
returns `<<"abc">>` first; the unchanged runtime returned `<<"def\n">>`.
With the fix, the native results match BEAM in all nine fixture cases,
including a re-arm while the socket is still armed and peer close, where
both drop the unfinished line.

Reproduce with a freshly built runtime and compiler (Rust 1.100.0):

```sh
./target/release/nera test tcp_line_partial -j 1 --timeout 30
beam_dir=$(mktemp -d)
erlc -o "$beam_dir" tests/tcp_line_partial.erl
for backend in inet socket; do
    erl -kernel inet_backend "$backend" -noshell -pa "$beam_dir" \
        -eval 'ok = tcp_line_partial:test(), halt().'
done
rm -rf "$beam_dir"
```

Every successful run prints `tcp_line_partial_ok`. The comparison covers the
reactor path only; the reader used without the reactor was not run.

## proc_lib startup failure regression

On macOS arm64 with Rust 1.99.0 and Erlang/OTP 29.1.2, the same
`tests/proc_lib_init_crash.erl` fixture passes natively and on BEAM.
Before the fix, main `036272267d8b578c1354f178f395f29f907676f2` fails the
first trapping-caller start with `start_link_still_waiting` after five seconds.
With the fix, both `proc_lib:start_link/3,5` return `{error, Reason}` to
trapping callers and exit non-trapping linked callers with BEAM's reason for
an error, exit or uncaught throw before acknowledgement. The fixture also
checks normal pre-ack termination, mailbox cleanup, both `init_ack` forms,
metadata and preserved post-ack links.

Reproduce with a freshly built runtime and compiler:

```sh
./target/release/nera test proc_lib_init_crash -j 1 --timeout 30
beam_dir=$(mktemp -d)
erlc -o "$beam_dir" tests/proc_lib_init_crash.erl
erl -noshell -pa "$beam_dir" -eval 'ok = proc_lib_init_crash:test(), halt().'
rm -rf "$beam_dir"
```

The fixture must reach `proc_lib_init_crash_ok`; the native test runner checks
this completion marker, and BEAM prints it. This is a scoped regression, not a successful
Ranch or Cowboy startup: neither integration was rerun for this change.
`start_link/5` now honors finite timeouts; spawn options remain ignored.
The timeout regression below covers that separate correction.

## proc_lib startup timeout regression

`tests/proc_lib_start_timeout.erl` checks finite and zero startup timeouts,
child termination even when it traps exits, caller survival in both exit modes,
unrelated mailbox messages and startup-signal cleanup. It also checks finite
and infinite successful acknowledgement with the link preserved, and a child
crashing before a finite deadline. Its required completion marker is
`proc_lib_start_timeout_ok`.

Reproduce with a freshly built runtime and compiler:

```sh
./target/release/nera test proc_lib_start_timeout -j 1 --timeout 30
beam_dir=$(mktemp -d)
erlc -o "$beam_dir" tests/proc_lib_start_timeout.erl
erl -noshell -pa "$beam_dir" -eval 'ok = proc_lib_start_timeout:test(), halt().'
rm -rf "$beam_dir"
```

On Linux x86_64 with Rust 1.100.0 and OTP 27, the repaired implementation
passes ten consecutive runs with both default native schedulers and
`NERA_SCHEDULERS=1`; the same fixture passes ten times on BEAM. Nera's own
library also passes ten times on BEAM when renamed to avoid replacing OTP's
core module. Each run reaches the completion marker and confirms the child is
dead before startup returns.

The original implementation fails this fixture's bounded startup watchdog
natively and as a renamed library on BEAM. Native execution reports
`start_link_still_waiting` before the runner's outer timeout. OTP 27 returns
`{error, timeout}` and terminates the unacknowledged child.
This fixture does not establish Ranch/Cowboy integration, other native
platforms or spawn-option support.

## TCP port option and active count regression — 2026-12-27

`gen_tcp:listen(0, [{port, P} | Opts])` bound an ephemeral port, and
`inet:setopts(S, [{active, N}])` answered `ok` but delivered nothing. Ranch
calls the first form, so it could not listen on its configured port.

Results on macOS arm64 only, for the sources committed with this entry: the
three fixtures pass natively ten times each with the Unix reactor (kqueue) and
once each on BEAM OTP 29. `tcp_active_backend_policy:mio` passes natively. The
Rust tests in `ffi::gen_tcp::setopts_boundary_tests`
drive `setopts` with queued mail and ready bytes. Earlier heads of this change
also passed on Linux x86_64 (WSL2), on OTP 27 and OTP 29.2.1. The echo gate and
its FIN and receive-timeout checks passed on a GitHub-hosted Ubuntu runner for
the sources of an earlier head only; they have not been run at this head. The
Windows backend was compile-checked and linted for `x86_64-pc-windows-msvc`
only; it was not run, and epoll was not run. Cowboy and Ranch were not run for
this change, so this is a scoped regression of two socket calls, not a
successful listener startup.

`tests/tcp_listen_port_option.erl`, `tests/tcp_active_n.erl` and
`tests/tcp_active_n_handoff.erl` fail on a build without the change and print
`tcp_listen_port_option_ok`, `tcp_active_n_ok` and `tcp_active_n_handoff_ok`
with it. All three print their markers on BEAM with OTP 29 on macOS arm64; the
first two also printed them, at an earlier head, on OTP 27 and OTP 29.2.1 on
Linux (archive sha256
`7f2e7c33a3435b7c23f2c79f0b7d4901ae9fe06a63d0b3d7732d7267727bbe17`), which
supplied the expected values, including the list rule: integer `active`
entries apply last to first, with one notice for each that runs a count out.

Reproduce natively:

```sh
cargo build --release
target/release/nera build tests/tcp_active_n.erl -o /tmp/tcp_active_n -e tcp_active_n:test && /tmp/tcp_active_n
target/release/nera build tests/tcp_listen_port_option.erl -o /tmp/tcp_listen_port_option -e tcp_listen_port_option:test && /tmp/tcp_listen_port_option
target/release/nera build tests/tcp_active_n_handoff.erl -o /tmp/tcp_active_n_handoff -e tcp_active_n_handoff:test && /tmp/tcp_active_n_handoff
```

On BEAM: `erlc tests/tcp_active_n.erl && erl -noshell -eval 'tcp_active_n:test(),halt().'`.
The reactor entry is `tcp_active_backend_policy:mio`.

## TCP read errors

On macOS arm64, OTP 29.1.3's default `inet` backend was checked with a loopback
peer closed with `{linger, {true, 0}}`. With `{show_econnreset, true}` and
`{exit_on_close, false}`, an `{active, once}` receiver got
`{tcp_error, Socket, econnreset}` followed by `{tcp_closed, Socket}`. The
`active` option still read `once`. After switching to passive, a zero-wait
receive returned `{error, closed}`; reactivation succeeded without a second
`tcp_closed`. OTP's [`inet_drv.c`](https://github.com/erlang/otp/blob/OTP-29.1.3/erts/emulator/drivers/common/inet_drv.c)
uses the same error path for a connection that the system times out: passive
mode replies with the kernel error atom and closes the descriptor if
`exit_on_close` is true. OTP 29.1.3 also passed the extended
`tcp_exit_on_close` fixture with a clean peer FIN: the socket kept `active`
set to `once`, could still write, and did not repeat `tcp_closed` after either
reactivation or a later passive close that left the socket unconnected.
Reproduce the `tcp_exit_on_close_ok` marker on BEAM:

```sh
(
  set -e
  beam_dir=$(mktemp -d)
  trap 'rm -r "$beam_dir"' EXIT
  erlc -o "$beam_dir" tests/tcp_exit_on_close.erl
  erl -noshell -pa "$beam_dir" -eval 'ok = tcp_exit_on_close:test(), halt().'
)
```

On macOS 27.2.1 arm64 on 2026-12-31 with Rust 1.100.0, Nera at `b7daaf45`
passed the locked Rust workspace suite (993 runtime unit tests passed, one
ignored) and the corrected `tcp_exit_on_close` fixture printed
`tcp_exit_on_close_ok` in ten consecutive native runs. The production source
and fixture were unmodified for those runs. `tcp_active_backend_policy:mio`
printed `tcp_active_backend_policy_ok mio caller previous_owner whole_line`.

```sh
cargo build --release --locked -p nera-runtime
cargo build --release --locked -p nera
NERA_FMT_REQUIRE_OTP=1 cargo test --workspace --locked --no-fail-fast
(
  set -e
  native_dir=$(mktemp -d)
  trap 'rm -r "$native_dir"' EXIT
  target/release/nera build tests/tcp_exit_on_close.erl -j 1 \
    -o "$native_dir/tcp-exit-on-close" -e tcp_exit_on_close:test
  for run in 1 2 3 4 5 6 7 8 9 10; do "$native_dir/tcp-exit-on-close"; done
  target/release/nera build tests/tcp_active_backend_policy.erl -j 1 \
    -o "$native_dir/tcp-active-mio" -e tcp_active_backend_policy:mio
  "$native_dir/tcp-active-mio"
)
```

The shared regressions supply the kernel timeout at the read boundary; they
do not induce a network outage. The Unix inline test uses an actual loopback
reset. `tcp_recv_timeout` separately checks that a receive's own deadline
returns `timeout` and leaves the socket usable. The macOS run does not cover
native Windows or the Winsock policy entry.

On Windows x64 on 2026-12-31 with Rust 1.100.0 and Visual Studio 2022 Build
Tools (MSVC linker 14.44.35207), an unmodified Nera source copy at `b7daaf45`
passed the locked runtime suite (868 unit tests, four integration tests and
41 doc-tests) and both release builds. The `winsock` entry of the
[standalone backend policy check](tests/README.md#tcp-receive-timeout-regression)
printed `tcp_active_backend_policy_ok winsock previous_owner caller retained_error`.
It checks that an oversized active line reports `{tcp_error, Socket, emsgsize}`
and the following passive receive can still read the entire line.
`tcp_exit_on_close` printed `tcp_exit_on_close_ok` in ten consecutive runs.

Runtime Clippy initially rejected an unused `ActiveMode` import. It passed
on the same source with only the platform and test guard on that import,
which is the lint fix included here. The timeout regressions rejected both
an early socket close that replaced `etimedout` with `closed` and a zero-wait
read that discarded `WSAETIMEDOUT`; both passed with the source restored.

Run from an x64 Developer PowerShell for Visual Studio:

```powershell
cargo clippy -p nera-runtime --all-targets --locked -- -D warnings
cargo test -p nera-runtime --locked --no-fail-fast
cargo build --release --locked -p nera-runtime
cargo build --release --locked -p nera
.\target\release\nera.exe build tests\tcp_active_backend_policy.erl -j 1 -o tcp-active-winsock.exe -e tcp_active_backend_policy:winsock
.\tcp-active-winsock.exe
.\target\release\nera.exe build tests\tcp_exit_on_close.erl -j 1 -o tcp-exit-on-close.exe -e tcp_exit_on_close:test
1..10 | ForEach-Object { .\tcp-exit-on-close.exe; if ($LASTEXITCODE -ne 0) { throw 'tcp_exit_on_close failed' } }
```

## Cowboy plain-HTTP and HTTPS hello — 2026-12-29

On macOS 27 arm64 at main `9c806f0d`, a release build compared the same
Cowboy 2.23.0, Ranch 2.5.0 and Cowlib 2.24.0 pins with OTP 29.1.3. The
`hello` program now serves its handler from `cowboy:start_clear/3` and
`cowboy:start_tls/3` at once; the TLS listener uses the test certificate in
`tests/ssl_fixtures`. Both engines passed the same checks on each listener:
100 sequential 200 responses with the expected body on one keep-alive
connection, 404 on an unknown path and 20 concurrent clients. Both
`cowboy:stop_listener/1` calls returned `ok`, all 42 live connections reached
EOF and both ports refused new connections while the server stayed alive.

Every HTTPS client checked the certificate chain and its `127.0.0.1` address
entry. The keep-alive connection offered ALPN `http/1.1` and had it selected;
the concurrent clients offered none and had none selected. macOS's system
Python 3.9.6 (LibreSSL 2.8.3) negotiated TLS 1.2, so the script also sent one
request from Erlang/OTP's `ssl` client at exactly TLS 1.2 and one at exactly
TLS 1.3; both returned 200 with the expected body and the client reported the
version it asked for.

The fixture raises Cowboy's `request_timeout` to 60 seconds. With the 5-second
default, idle keep-alive connections can close on their own before or during
the stop, so the earlier plain-HTTP closure check did not show that the stop
closed them. With the longer timeout, removing either `stop_listener/1` call
made the closure check time out on BEAM. Cowboy waits up to its 1-second
`linger_timeout` for idle clients after `shutdown(write)`, one connection
supervisor after another. At `9c806f0d`, Nera's two stops took 10.0 seconds
and BEAM's 20.0 seconds in each of ten runs: Nera's `ssl:setopts/2` after
`ssl:shutdown(Socket, write)` returned `{error, closed}`, where OTP returns
`ok` and later delivers `{ssl_closed, Socket}`, so Cowboy skipped that wait for
TLS connections. On main `2f635f3a` plus the fix that makes a write shutdown a
half-close, as in OTP, Nera's two stops took 20.0 seconds and BEAM's 20.0
seconds, and every check passed on both engines.

At this base, a strict build reports 12 missing calls, none in `ssl`: five
`eprof` calls in `ranch_app`, four `trace` calls in `ranch` and three
`erlang:trace*` calls in `cowboy_tracer_h`. Each new check failed when the
behavior it guards was broken: a native build whose `ssl` ignored
`alpn_preferred_protocols` failed the ALPN check, and one whose server
offered only TLS 1.2 failed the TLS 1.3 request. On BEAM, a listener serving
the `wrongname` certificate failed Python's certificate check, and
Erlang/OTP's client refused the server when given the other test CA. The
comparison passed ten consecutive runs on each engine. Reproduce it with
[`tests/integration/cowboy/verify.sh`](tests/integration/cowboy/README.md).
This does not qualify HTTP/2, WebSockets, client certificates, production TLS,
sustained load, full upstream suites, application shutdown or other
platforms. The plain-HTTP record below remains historical.

## Cowboy plain-HTTP hello — 2026-12-28

On macOS 27 arm64 at main `e931b176`, a release build compared Cowboy 2.23.0
(`58363252df392d3b24fd680c01fd2994828a599f`), Ranch 2.5.0
(`0309a98e766d14445d9bf3863f21d737a150f883`) and Cowlib 2.24.0
(`09ab7bdee5ec27176df1c90f8f52f59e3f71a268`) with OTP 29.1.3. The same
plain-HTTP handler passed on both engines: 100 sequential 200 responses with
the expected body on one keep-alive connection, 404 on an unknown path, 20
concurrent clients, and an orderly listener stop with all 21 live connections
closed and new connections refused while the server remained alive.

At that base, a strict check reported 35 missing calls: 23 `ssl`, five `eprof`, four
`trace` and three `erlang:trace*`; the earlier probe also reported
`erpc:call/3`, which is now implemented locally. The `defer_undefined` build
is not a claim that those unexercised calls work. One native executable measured
80,711,712 bytes (79,878,336 bytes after `strip -x`);
one startup-to-ready sample was 0.526 seconds on Nera and 0.194 seconds on
BEAM. These are individual observations, not benchmarks. The prior lab probe
reported 58.7 MB stripped on an earlier base; the builds are not controlled
for a size comparison. Reproduce the pinned comparison with
[`tests/integration/cowboy/verify.sh`](tests/integration/cowboy/README.md).
This does not qualify TLS, HTTP/2, WebSockets, sustained load, full upstream
suites, application shutdown or other platforms. The older 2.20.0 analysis
below remains historical.

## Cowboy analysis — 2026-10-20

Cowboy **2.20.0** (`0a51d96698e1496720f9e13b4c1b91106dcc8a49`)
requires Ranch **1.8.1** (`10b51304b26062e0dbfd5e74824324e9a911e269`)
and Cowlib **2.21.0** (`81161a5350dbec9d73a204c903cd23a2e3560e90`).
These are external, unmodified sources, not the separate Cowlib 2.20.0 test pin.

On **macOS 27.0 arm64**, **Rust 1.99.0**, a fresh release compiler/runtime
from unchanged main `24f046a2b2c17ee52138f67fd642bd7265fd7309` still panics
with exit **101** in `pattern.rs`: `Pattern::Record should have been desugared
to Pattern::Tuple`. Both the single HTTP/2 module (includes resolved) and the
full dependency-directory check reproduce it. In particular, Cowboy matches
`#{StreamID := Stream = #stream{...}}`; the record-normalization walk previously
skipped map values. It also skipped nested patterns in string-prefix tails.

With the normalization correction, the same single-module check exits **1**
with **56 unresolved-function diagnostics**, including source locations and
missing-module explanations (for example `cow_http:parse_fullpath/1`). An
include path resolves headers, not dependency modules. The dependency-directory
check stops at `cowboy_router.erl:107`, with exit **1**, **one explicit error**
(`binary_to_atom/2` undefined) and 11 warnings. A separate minimal conversion
module reproduces that error using the unchanged-main compiler.

At that revision, the command parsed all **68 external modules**, but reached
semantic checks for only the first **20**, in path order. It lowered **19**
before the semantic error in `cowboy_router` ended the check; this was not a
completed dependency-chain analysis or evidence that the whole chain is
panic-free. It never reached semantic checks or lowering for:

- `cowboy_static`, `cowboy_stream`, `cowboy_stream_h`, `cowboy_sub_protocol`,
  `cowboy_sup`, `cowboy_tls`, `cowboy_tracer_h`, `cowboy_websocket` or
  `cowboy_webtransport`;
- any module of **Cowlib 2.21.0**, including `cow_http3_machine`, which also
  contains a record in a map pattern;
- any module of **Ranch 1.8.1**.

**After `binary_to_atom/2`.** On the same platform, a fresh release from main
`222aea92746766b90d6d930598276740677adb3e` plus the `binary_to_atom/2` change
passes `cowboy_router`. The dependency-directory check then exits **1** with
**one error** and 96 warnings at `cow_multipart.erl:147`:
`undefined variable: 'Stream2'`. Lowering rejects
`<< Boundary:BoundarySize/binary, "--", Stream2/bits >>` when `Boundary` is
already bound. A minimal module matching `<<Boundary:4/binary, "--", Stream2/bits>>`
with a bound `Boundary` fails the same way with the unchanged-main compiler;
OTP 29 compiles and matches it.

The rerun reaches semantic checks for **48** of the 68 external modules and
lowers **47**: all **29** Cowboy modules, including the nine listed above, and
the first **18** Cowlib modules in path order, including `cow_http3_machine`.
`cow_multipart` is checked but not lowered. The check never reaches semantic
checks or lowering for `cow_qpack`, `cow_qs`, `cow_sse`, `cow_uri`,
`cow_uri_template`, `cow_ws` or any Ranch 1.8.1 module. The single-module
`cowboy_http2.erl` result is unchanged: 56 diagnostics, exit 1.

**After bound binary segment values.** On the same platform, a fresh release
from main `8d575de` (which includes `binary_to_atom/2`) plus the
bound-segment change passes `cow_multipart`. The dependency-directory check
then exits **1** with **one error** and 116 warnings at `cow_ws.erl:142`:
`function 'is_map_key/2' is undefined`, in a guard. A minimal module calling
`is_map_key/2` in a guard or a body fails the same way with the
unchanged-main compiler; OTP 29 compiles and runs it.

The rerun reaches semantic checks for **54** of the 68 external modules and
lowers **53**: all 29 Cowboy modules and the first **24** Cowlib modules,
including `cow_multipart`, `cow_qpack`, `cow_qs`, `cow_sse`, `cow_uri` and
`cow_uri_template`. `cow_ws` is checked but not lowered. The check never
reaches semantic checks or lowering for any Ranch 1.8.1 module. The
single-module `cowboy_http2.erl` result is unchanged: 56 diagnostics, exit 1.

**After `is_map_key/2` (2026-10-21).** A fresh release from main `ae0a2f8`
plus the map-key BIF correction passes `cow_ws.erl:142`. The same unchanged
main reproduces the preceding result: 53 external modules lowered, one error
and 116 warnings. With the correction, the check reaches semantic checks for
**59** of the 68 external modules and lowers **58**: all **29** Cowboy
modules, all **25** Cowlib modules, and Ranch's `ranch`, `ranch_acceptor`,
`ranch_acceptors_sup` and `ranch_app`. It then exits **1** with **two errors**
and 122 warnings in `ranch_conns_sup.erl`: undefined `node/1` at line 87 and
`get_keys/1` at line 249. The nine later Ranch modules are parsed but not
semantically checked or lowered. The single-module `cowboy_http2.erl` check
still reports 56 unresolved-call diagnostics, exit 1.

The correction registers both auto-imported `is_map_key/2` and qualified
`erlang:is_map_key/2`, sharing `maps:is_key/2`'s exact lookup and dynamic
runtime dispatch. Non-maps now raise `{badmap, Map}` in bodies; even negated
guards fail instead of accepting a non-map. On unchanged main, the
unqualified and qualified calls both fail compilation, while `maps:is_key/2`
incorrectly returns `false` for non-maps. The corrected original probe prints
`[absent,present,true]`, matching OTP 29. `tests/map_key_bif.erl` passes on
both engines with the explicit `map_key_bif_ok` completion marker. It covers
13 present/absent exact-key cases, eight non-map terms, direct/dynamic/fun
calls, positive/negated guards, guard error recovery and the Cowlib
negotiation conjunction. Platform: macOS 27 arm64, Rust 1.99.0, OTP 29.

**After `node/1` (2026-10-22).** A fresh release runtime/compiler from main
`dd7a00f` plus the local-node BIF implementation passes
`ranch_conns_sup.erl:87`: Ranch uses `node(SupPid)` in its `nodedown` exit.
The check still reaches semantic checks for **59** of the 68 external modules
and lowers **58**; `ranch_conns_sup` still cannot lower because `get_keys/1`
at line 249 is undefined (exit **1**, **one error**, **85 warnings**).
The nine later Ranch modules remain unchecked beyond parsing. The
single-module HTTP/2 result remains 56 unresolved-call diagnostics, exit 1.
The unchanged-main build reproduces both missing BIFs, with 85 warnings.

The minimal `node(self())` program fails compilation on unchanged main and
prints `nonode@nohost` with the correction, matching OTP 29. The registry's
existing `node/0` entry also lacked a runtime implementation: it compiled but
raised `undef`. Both arities now share the local `nonode@nohost` result.
`tests/bif_node.erl` passes natively and on BEAM, printing `bif_node_ok` after
checking live/dead PIDs, ordinary/monitor/atomics references, 17 invalid term
cases, unqualified/qualified calls, apply and fun references, Ranch's exit
shape and guard failure/recovery (including negation and inequality).
The supported scope is local PIDs and references only: Nera does not represent
ports or preserve distributed identifier origins. Platform: macOS 27 arm64,
Rust 1.99.0, OTP 29.0.4.

```sh
./target/release/nera test bif_node -j 1 --timeout 30
work=$(mktemp -d)
erlc -o "$work" tests/bif_node.erl
erl +S 1 -noshell -pa "$work" -eval 'ok = bif_node:test(), halt().'
rm -rf "$work"
```

**After `get_keys/1` (2026-10-22).** On macOS 27 arm64 with Rust 1.99.0,
a fresh locked release from main `dd7a00f` plus the value-filtered dictionary
lookup no longer reports undefined `get_keys/1` at `ranch_conns_sup.erl:249`.
The same pinned dependency check exits **1** with **one error** (`node/1`
at line 87, tracked separately as NERA-66) and 85 warnings. Unchanged main
`dd7a00f` reports both undefined calls, exit 1, with the same warning count.
The external-module coverage is unchanged: **59** semantically checked,
**58** lowered, and nine later Ranch modules parsed only. The single-module
HTTP/2 check still exits 1 with 56 unresolved-call diagnostics.

The minimal probe `put(child, active), get_keys(active)` fails compilation on
unchanged main; the correction returns `[child]`, matching OTP 29. Both
unqualified and qualified calls return that result. The shared native/BEAM
regression `tests/process_dict_get_keys.erl` reaches
`process_dict_get_keys_ok`. It covers direct, qualified, dynamic and fun calls;
multiple, empty and absent matches; integer/float distinctions at every depth;
compound, binary, bitstring, pid, reference and fun values; non-atom keys;
unchanged dictionary contents and `get_keys/0`; updates, erasure and process
isolation with Ranch's active/removed child-state pattern. Results are compared
without assuming key order.

OTP 29 also exposed a required correction in the existing exact comparator:
positive and negative float zero are distinct under `=:=` (OTP 27+), including
inside compounds. The native baseline prints `[true,true,true]` for direct
exact, tuple exact and numeric comparisons of opposite zeros; the corrected
runtime and BEAM both print `[false,false,true]`. The shared exact comparator
also governs pattern matching: float-literal patterns such as `f(0.0)` and
`case X of 0.0 -> ... end` no longer match `-0.0`. A variable already bound
to `0.0` likewise rejects `-0.0` in a pattern. Literal `=:=` and `=/=` folding
uses the same bit identity; numeric `==` remains unchanged. The existing
`list_operator_contracts.erl` regression now retains `{tag,0.0}` when
subtracting `{tag,-0.0}`, matching BEAM instead of its previous expectation
that also failed on OTP 29.

**Combined `node/1` and `get_keys/1` (2026-10-22).** A fresh locked release
at `1497b46`, based on main `e15b45b`, passes both former Ranch blockers at
`ranch_conns_sup.erl:87,249`. The same pinned check now lowers **83 modules**:
all **68 external modules** (29 Cowboy, 25 Cowlib and 14 Ranch), plus 15 bundled
modules. This includes `ranch_conns_sup` and the nine later Ranch modules that
the isolated corrections above could not check beyond parsing.

The check reaches global unresolved-call validation and exits **1** with
**90 unresolved calls** and **90 warnings**. Remaining gaps include
`zlib:open/0`, `zlib:deflateInit/6`, `zlib:inflateInit/2` and
`zlib:safeInflate/2`, as well as other unsupported OTP APIs. Compression support
is the starting point for further compatibility work, not part of this fix.
The pinned third-party sources remain unmodified and external. No server build,
linking, startup, HTTP request or runtime compatibility is established.

The full serial local gate at the same `1497b46` revision passes: locked runtime
and compiler release builds, strict workspace Clippy, **2,047 Rust tests**
(one ignored), allocator validation and **408 native tests** (two existing
OneCached skips). The expanded dictionary regression also passes on OTP 29;
both engines print `process_dict_get_keys_ok`. GitHub workflows remain paused.

**After OTP import resolution and main #135–137 (2026-10-23).** On
macOS 27.0 arm64, Rust 1.99.0 and OTP 29.0.4, the resolver based on main
`a6dcd8c` recognizes all 183 signatures from the pinned `erl_internal:bif/2`
catalogue without claiming missing native implementations. The preprocessed
production-source audit covers all **68 modules** and **54 distinct OTP
auto-imports**; none is absent from the catalogue.

The dependency-directory check parses and lowers **all 68 external modules**
(29 Cowboy, 25 Cowlib, 14 Ranch), plus 15 built-in stdlib modules. It exits **1**
with **90 unresolved-function errors and 90 warnings** at final capability
validation. Main #135 supplies native `get_keys/1`, which now resolves and
passes `process_dict_get_keys.erl`; neither `node/1` nor `get_keys/1` appears
among the diagnostics. Remaining targets include `erlang:send/3`,
`erlang:function_exported/3`, `ets:match/2`, `crypto:hash/2` and zlib APIs.
No successful Cowboy native build or server execution is claimed.

The complete final-version gate passes after building the runtime before the
compiler: release builds, workspace Clippy, **2,067 Rust tests** (one ignored
release-only measurement), allocator validation and **415 native tests**.
The same two external-OneCached native tests remain explicitly skipped; no
test fails. This includes the merged process-dictionary and binary-generator
regressions as well as both import-resolution completion fixtures.

The catalogue equals OTP 29.0.4's abstract-code enumeration. All **27 CLI
semantic probes** and five strict/deferred integration checks pass. They cover
ignored non-signature suppression entries and the now-available `get_keys/1`,
while compiler-specific record forms and missing native targets still receive
explicit errors. The two import fixtures also pass on BEAM. Linux/Windows
native execution and full Cowboy compatibility remain unverified.

Reproduce the catalogue and semantic checks below. The production-source audit
runs in the clone block that follows, before its sources are removed:

```sh
python3 scripts/update-otp-auto-imports.py --check
python3 scripts/test-import-resolution.py --nera ./target/release/nera
./target/release/nera test 'import_resolution*' append_element -j 1 --timeout 30
python3 tests/integration/eunit/deferred_calls.py --nera ./target/release/nera
```

Each fix requires rerunning the check before drawing conclusions about the
remaining modules. None of these results establishes successful Cowboy
compilation or runtime support.

Reproduce from the project root after the locked release build (third-party
sources stay outside the project):

```sh
cargo build --release --locked
NERA="$PWD/target/release/nera"
work=$(mktemp -d)
mkdir "$work/deps"
for spec in \
  cowboy:0a51d96698e1496720f9e13b4c1b91106dcc8a49 \
  ranch:10b51304b26062e0dbfd5e74824324e9a911e269 \
  cowlib:81161a5350dbec9d73a204c903cd23a2e3560e90
do
  name=${spec%%:*}; commit=${spec#*:}
  git init -q "$work/deps/$name"
  git -C "$work/deps/$name" remote add origin "https://github.com/ninenines/$name.git"
  git -C "$work/deps/$name" fetch --depth 1 origin "$commit"
  git -C "$work/deps/$name" checkout --detach FETCH_HEAD
done
escript scripts/audit-auto-imports.escript "$work/deps" crates/nera-ir/src/otp_auto_imports.rs
(cd "$work"; "$NERA" check deps/cowboy/src/cowboy_http2.erl -I deps)
# Expected: explicit diagnostics, exit 1; not panic/101.
(cd "$work"; "$NERA" check --deps-dir deps)
# With the resolver on main a6dcd8c: all 83 modules lower (68 external + 15 bundled).
# Both Ranch BIF blockers resolve. Final validation exits 1 with 90 unresolved
# native targets, including zlib APIs, and 90 warnings.
rm -rf "$work"
```

**After native `erlang:send/3`.** With the same Cowboy, Ranch and Cowlib pins
above, `nera check --deps-dir deps` on Linux x86-64 with locked Rust 1.100.0
exits 1 with **70 errors and 66 warnings**, down from 71 errors and 66 warnings
on unchanged main `40999f5`. The only removed diagnostic is the unresolved
`erlang:send/3` in Ranch's `ranch_conns_sup:active_connections/1`, which uses
`[noconnect]`. Other unresolved calls remain; no Cowboy build, link or execution
is established. The standalone `bif_send` regression checks native delivery and
return values for both arities against non-distributed Erlang/OTP 29.0.5;
see [the test instructions](tests/README.md#native-send-built-ins).

Run the value-filtered dictionary regression on both engines:

```sh
./target/release/nera test process_dict_get_keys process_dict comparison_ops map_key_bif -j 1 --timeout 30
work=$(mktemp -d)
erlc -o "$work" tests/process_dict_get_keys.erl
erl +S 1 -noshell -pa "$work" -eval 'ok = process_dict_get_keys:test(), halt().'
rm -rf "$work"
```

`tests/record_nested_patterns.erl` uses the same stream-map shape to check
record tags/arity, wildcarded omitted fields, aliases, repeated bindings,
missing keys and mismatches. It also exercises nested records/maps under
lists/tuples, matches, closures, generators, receive and try clauses, and
string-prefix tails. The original compiler panics while compiling this probe;
the corrected compiler executes all assertions and prints
`record_nested_patterns_ok`, matching **OTP 29 / ERTS 17.0.4**. The IR regression
lowers this same fixture and structurally verifies the result.

```sh
cargo test -p nera-ir --locked
./target/release/nera test record_nested_patterns record_basic include_record \
  'match_*' 'map_*' -j 1 --timeout 30
work=$(mktemp -d)
erlc -o "$work" tests/record_nested_patterns.erl
erl +S 1 -noshell -pa "$work" -eval 'record_nested_patterns:test(),halt().'
rm -rf "$work"
```

The targeted native run passes **25/25**. This is an analysis/pattern-lowering
fix, not a Cowboy HTTP/2 protocol campaign. Listener startup, OTP APIs, linking,
HTTP requests, TLS, WebSocket, other platforms and complete Cowboy compatibility
remain unverified. No upstream source is patched or vendored; CI remains paused.

`tests/bif_binary_to_atom.erl` uses the `cowboy_router` binding shape and checks
`binary_to_atom/1,2` with `utf8`, `unicode` and `latin1`, heap and
reference-counted sub-binaries, and qualified, `apply` and fun-reference calls.
It expects `badarg` for unknown encodings, non-binaries, bitstrings and invalid
UTF-8 up to 1,020 bytes. It expects `system_limit` above 255 characters and,
before decoding, for longer input, including a 16 MiB binary. The
unchanged-main compiler rejects it as undefined; the corrected compiler and
**OTP 29** both print `bif_binary_to_atom_ok`.

```sh
./target/release/nera test bif_binary_to_atom -j 1 --timeout 30
work=$(mktemp -d)
erlc -o "$work" tests/bif_binary_to_atom.erl
erl +S 1 -noshell -pa "$work" -eval 'ok = bif_binary_to_atom:test(), halt().'
rm -rf "$work"
```

`tests/try_catch_bound_vars.erl` checks bound variables in `try ... of` and
`catch Class:Pattern` against **OTP 29** on macOS 27 arm64, with Rust 1.99.0.
It covers bare reason variables
(including the former catch fast path), guarded and compound patterns,
integer/float exact equality, fixed/UTF/rest binary segments, preservation
of outer deferred tails, bound or repeated class names, fresh bindings and
re-raising when no clause matches. Try-of sees body bindings, but catch
clauses use only the bindings from before the protected body. The IR regression
also verifies that body-only registers cannot be read by catch patterns in
unsafe-name programs that Nera currently accepts but OTP rejects. Both runtimes print
`try_catch_bound_vars_ok`; before the correction, the four calls
`try_of(1,1)`, `try_of(1,2)`, `catch_throw(1,1)`, `catch_throw(1,2)` all
returned `matched` instead of `[matched,other,matched,other]`.

```sh
cargo test -p nera-ir --locked test_try_catch_bound_vars_lowers
./target/release/nera test try_catch_bound_vars -j 1 --timeout 30
work=$(mktemp -d)
erlc -o "$work" tests/try_catch_bound_vars.erl
erl +S 1 -noshell -pa "$work" -eval 'ok = try_catch_bound_vars:test(), halt().'
rm -rf "$work"
```

`tests/binary_bound_segment.erl` uses the `cow_multipart:parse_headers/2`
shape: a deferred tail from the function head, matched against
`<<Boundary:BoundarySize/binary, "--", Stream2/bits>>` and
`<<Boundary:BoundarySize/binary, Stream2/bits>>` with `Boundary` bound. It also
checks bound integer, float, UTF and tail segments with exact equality,
names repeated inside one binary or across a tuple, recursive heads that read
a reused match context, and the same rule in `case`, match expressions,
function heads, guards, `receive` and `maybe`. `maybe ?=` and list and binary
comprehension generators bind names before the match runs; they are covered
with repeated names, bound tails and bodies that do not use the name.
An outer deferred tail keeps its value after a `try ... of` or `catch` binary
pattern names it. Fun
heads and comprehension generators still introduce fresh variables,
including a name an earlier generator bound, and a later generator's size
may name an earlier generator's variable. The
unchanged-main compiler rejects it with `undefined variable: 'Stream2'`; the
corrected compiler and **OTP 29** both print `binary_bound_segment_ok`. With
only the lowering half of the change, the test fails at runtime because
`parse_headers(<<"--abce--x">>, <<"abcd">>)` returns `{done, <<"x">>}`
instead of `more`. The IR regression lowers this same fixture and
structurally verifies the result.

```sh
cargo test -p nera-ir --locked test_binary_bound_segment_lowers
./target/release/nera test binary_bound_segment -j 1 --timeout 30
work=$(mktemp -d)
erlc -o "$work" tests/binary_bound_segment.erl
erl +S 1 -noshell -pa "$work" -eval 'ok = binary_bound_segment:test(), halt().'
rm -rf "$work"
```

The map-key BIF regression uses the same source on native Nera and BEAM:

```sh
cargo test -p nera-ir --locked is_map_key_is_available_as_a_bif
./target/release/nera test map_key_bif -j 1 --timeout 30
work=$(mktemp -d)
erlc -o "$work" tests/map_key_bif.erl
erl +S 1 -noshell -pa "$work" -eval 'ok = map_key_bif:test(), halt().'
rm -rf "$work"
```

## I/O field formatting — 2026-10-19

The Cowlib HTTP/2 campaign exposed EUnit's literal `[done in ~.3f s]` timing
line and shifted arguments after width controls. A separate formatter regression
now compares `io:format/2`, `io:fwrite/2` and `io_lib:format/2` with BEAM
**OTP 29.0.4**, on **macOS arm64** with **Rust 1.99.0**. The EUnit timing example
prints `[done in 0.019 s]` for `19/1000`; `~5w ~w` prints `    a b` for `[a,b]`.
Static/dynamic width, precision and padding, decimal float rounding, string
truncation/adjustment, per-binary Unicode/Latin-1 fallback, integer radix and
prefix forms, accepted modifiers, overflow and later-argument alignment are
covered by `tests/io_format_fields.erl`. That regression fails on the previous
runtime and passes on BEAM and the corrected runtime. A debug Rust regression
also guards large-magnitude `~g` selection without arithmetic overflow.
Map-order modifiers are accepted and consume their arguments, but output order
is unchanged; the `~k`/`~K` sorting remains unimplemented.

Reproduce after `cargo build --release --locked`:

```sh
./target/release/nera test 'io*format*' -j 1 --timeout 30
work=$(mktemp -d)
erlc -o "$work" tests/io_format_fields.erl
erl -noshell -pa "$work" -eval 'io_format_fields:test(),halt().'
rm -rf "$work"
```

The test owns the exact stdout sequence and a completion marker, plus returned
io_lib strings and invalid-input checks. No Cowlib suite was rerun for this
isolated formatting fix; historical campaign results and fingerprints remain
unchanged. Full `~p` pretty layout, `~P`/`~W` depth controls, `error_logger`
formatting and other-platform execution are not established by these checks.

## OTP syntax: parenthesized specs, strict list generators, record wildcards and ranges

**Tested — scoped pass** on macOS arm64 with Rust 1.100.0 and Erlang/OTP
29.1.3 (ERTS 17.1.2). Four standalone modules compiled and ran on BEAM.
Before the fix, `nera check` and `nera build` each rejected all four modules.
With the fix, both commands exit 0 for each module, and the four native
executables reach their completion markers. This covers `-spec(main() -> ok).`,
`[X || {X, _} <:- List]`, `#packet{id = 1, _ = []}`, and
`-type msg_id() :: 0 .. 2147483647.`; it is not an OTP application build.

The native regressions check that a strict list generator fails on the
first unmatched element with `{badmatch, Element}`, that an improper list
still fails with `{bad_generator, Tail}`, and that record wildcards supply
omitted fields without overriding explicitly named fields. Run the same
regressions on both engines:

```sh
./target/release/nera test strict_list_generator record_wildcard_fields -j 1 --timeout 30
work=$(mktemp -d)
erlc -o "$work" tests/{strict_list_generator,record_wildcard_fields}.erl
erl +S 1 -noshell -pa "$work" \
  -eval 'ok = strict_list_generator:test(), ok = record_wildcard_fields:test(), halt().'
rm -rf "$work"
```

This scope does not include strict binary or map generators, zip generators,
full type checking or compiling the full OTP source tree with Nera.

## Candidates without recorded project-level validation

Versions and platforms below are **not selected or validated**. These are
projects already mentioned in dependency examples or roadmaps, not an
exhaustive list of the Erlang ecosystem. Unlisted projects have unknown status.

| Project | Status | Reason for tracking / next validation scope |
| --- | --- | --- |
| **JSX** | Not tested | Appears in [dependency examples](docs/DEPENDENCY_MANAGEMENT.md). Pin a version and validate JSON encode/decode behavior. |
| **Ranch** | Not tested | Follow-on target: validate listener startup, connections and shutdown. The [Cowboy dependency analysis](#cowboy-analysis--2026-10-20) is not a Ranch runtime pass. |
| **Cowlib — remaining modules** | Not tested | The named utility, HTTP and HPACK workloads have scoped evidence above. `cow_http2` and `cow_http2_machine` have the three-test and one-test upstream EUnit results above, not exhaustive API/protocol validation. The Cowlib 2.22.0 example calls `cow_iolists` and every other module once or more, but that is a smoke check, not functional validation. Compilation as a dependency is not functional validation. |
| **ejabberd** | Not tested | [Flagship roadmap](docs/FLAGSHIP_ROADMAP.md) target. A demo or extracted module does not establish full ejabberd compatibility. |
| **RabbitMQ** | Not tested | [Flagship roadmap](docs/FLAGSHIP_ROADMAP.md) target; select and identify a bounded module/service scope first. |
| **EMQX** | Not tested | [Flagship roadmap](docs/FLAGSHIP_ROADMAP.md) target; select and identify a bounded module/service scope first. |

## Keeping this register useful

Update this file in the same change that adds a project integration, records
a new validation result, fixes a project blocker, or discovers a regression.
Do not promote a status merely because a missing API was implemented or a CI
job was added. Record an actual result, including failures and skipped checks.

For each new result, retain:

1. Upstream version and commit, dependencies, and any source patches or adapters.
2. Nera revision and whether the worktree was modified, with a fresh compiler
   and matching runtime build (or their recorded hashes).
3. Run date, OS/architecture, toolchain and BEAM/OTP version when comparing.
4. Reproduction commands, test/workload scope, pass/fail/skip counts, and a
   repository evidence file or durable CI run/artifact link.
5. Known limitations, the failing stage (check/build/link/run/behavior), and
   the next concrete blocker or issue when applicable.

Keep independent rows when platforms, versions or workloads have different
outcomes. Preserve earlier failures in linked evidence when a rerun supersedes
them. A successful cross-build is not execution on the target platform.

General compiler readiness remains in [project status](docs/PROJECT_STATUS.md);
this file is the entry point for compatibility of named external projects.

### Thoas differential corpus after shared float options — 2026-12-10

On macOS 27.2.1 arm64 with Rust 1.100.0 and OTP 29.1.3, a fresh Nera build from
main `498d9ed2` with the float conversion change applied agreed with BEAM on
**80/80** cases: 30 valid, 30 error, 14 boundary and 6 option cases, with no
failures or skips. The runner compiled unchanged Thoas 1.2.1
(`7cdcec7e52b80d2869900893b2acf47199d84190`), which has no runtime dependencies.

```sh
cargo build --release --locked -p nera-runtime
cargo build --release --locked -p nera
python3 tests/integration/thoas/differential/runner.py
```

This record keeps the results and reproduction commands, not the raw runner
report. The tested compiler and runtime had these SHA-256 digests:

- Compiler: `3cc7b859452ba326f3ae3635c15256bef52189b9fb5fc2aab9939d4774bbd6b8`
- Runtime archive: `4b5f001128048024926457bc77d0db13c38c10e8d0cc5abe4fe649a9b54a5f54`

This rechecks the
[differential corpus](tests/integration/thoas/README.md#reproducible-beamnera-differential-validation),
not the full upstream suites or binary-sharing behavior.

### Thoas memory sharing — 2026-10-11

The pinned Thoas 1.2.1 source is compiled unchanged on BEAM (OTP 29.0.5) and
Nera on macOS arm64. The project-owned probe measures decoded terms before any
transport: both engines retain 210 bytes for default key/value views, 101/102
bytes with full copy, and the corresponding mixed sizes for each partial-copy
option. This closes the memory-observation gap for these four scenarios;
it does not claim allocator equivalence for arbitrary binaries or a complete
native EUnit run. Nested includes and macro stringification are fixed; the remaining native assertion failures and EUnit runner gap are described in the capture validation below.
See [reproduction and evidence](tests/integration/thoas/README.md#memory-sharing-validation--2026-10-11).

### Thoas native EUnit preprocessing — 2026-10-11

The nested include failure and macro arity collision are fixed. A smoke test
using the installed OTP 29.0.5 `eunit.hrl` and `assert.hrl` runs on BEAM and Nera.
At this validation stage, the pristine Thoas test module still failed on
`??Expression` (`undefined macro: ?`), so no native EUnit assertions ran. This
preprocessing blocker was subsequently fixed; see the later validation stages.
See [reproduction and evidence](tests/integration/thoas/README.md#native-eunit-preprocessing--2026-10-11).

### Thoas macro stringification — 2026-10-11

`??Expression` is now supported. The project-owned OTP assertion probe runs on
BEAM and Nera and verifies both a successful assertion and the text/value fields
of a deliberately failing assertion. At this validation stage, the pristine
Thoas test module passed preprocessing but failed on `-import` calls (`null/0`
and `string/1` reported undefined). Import support was subsequently added. The EUnit runner and autoexport parse transform
remain unvalidated; no full native Thoas EUnit run is claimed.
See [evidence and reproduction](tests/integration/thoas/README.md#macro-stringification--2026-10-11).

### Thoas explicit imports — 2026-10-11

The original pinned sources are compiled outside this repository. A project-owned
probe directly exercises imported `true/0`, `false/0`, `null/0`, `string/1` and
`float/1` on BEAM and Nera, requiring `THOAS_IMPORTS_OK` on both engines.
The differential corpus passes again: **80/80 cases agree** with the updated compiler.
At this validation stage, the original EUnit module passed import resolution
but failed with `undefined variable: 'Expected'` at line 35. An isolated nested
closure reproduced the issue without Thoas or OTP headers. This capture defect
was subsequently fixed; see the current native assertion results below. The
EUnit autoexport transform and runner remain unvalidated.
[Commands and results](tests/integration/thoas/README.md#explicit-imports--2026-10-11),
[validation evidence](tests/integration/thoas/import-evidence.json).

### Thoas nested closure capture — 2026-10-11

The `Expected` capture defect is fixed. The original test module now compiles.
On BEAM, the original EUnit suite passes **36/36**. An external adapter executes
those assertion bodies individually inside Nera: **26 pass, 10 fail**. Assertion
21 exposes default 8-bit binary string literal semantics (`<<"🤔">>` gives `[20]`
on BEAM versus UTF-8 bytes on Nera); assertions 27–29 and 31–36 fail with
`badmatch` while encoding objects. Their root cause is not established here.
These results do not validate the native EUnit runner or autoexport transform.
The separate **80/80 differential corpus still passes**. The capture regression
passes on both engines; **1,792 Rust tests** and Clippy pass (one test ignored).
[Commands and scope](tests/integration/thoas/README.md#nested-closure-capture--2026-10-11),
[evidence](tests/integration/thoas/capture-evidence.json).

### Automated Thoas regression checks

Linux CI requires the direct memory and OTP probes and all 36 native assertion
bodies. The previous ten failure exemptions are removed. Any missing completion
marker, nonzero exit or assertion failure fails the check. This validates the
assertion bodies through the adapter, not the native EUnit framework.
[Policy and commands](tests/integration/thoas/README.md#automated-regression-gates).

### Thoas native assertion corrections — 2026-10-11

All 36 assertion bodies now pass in Nera. The emoji failure came from lowering
binary string segments as UTF-8 source bytes instead of codepoints truncated to
8 bits. The nine object-encoding failures shared a runtime defect: a global
trampoline re-entry guard skipped nested non-tail call resolution, losing the
caller continuation. The runtime now distinguishes iterative tail dispatch from
ordinary calls that must resolve their nested chains before returning.
Rust and Erlang regressions cover both defects, exception propagation and
100,000 dynamic tail calls. [Reproduction and scope](tests/integration/thoas/README.md#native-assertion-corrections--2026-10-11).

## Base64 list decoding — 2026-10-13

The incremental native implementation of `base64:decode/2` for list inputs is
checked directly against Erlang/OTP 29.0.5 on macOS arm64. The deterministic
corpus covers 67,529 values and exception class/reason results, including
alphabet/padding options, whitespace, partial quartets, large nonuniform data,
out-of-range integers, floats, improper tails and error precedence.

This intentionally corrects differences from Nera's former eager Erlang list
implementation: for example `[512]` and `[65.0]` raise `badarg`, and
`[$*,$A,$A,$A,bad]` raises `badarg` before reaching the trailing atom. The old
Erlang implementation remains only as a frozen benchmark reference; it is no
longer the list compatibility oracle. Binary decode and encode retain their
existing frozen-reference and BEAM checks.

Reproduce with `python3 scripts/test-base64.py --nera /absolute/path/to/nera`
and `python3 scripts/test-base64-scheduler.py --nera /absolute/path/to/nera`.
The latter checks logical progress with one scheduler on both runtimes. Native
work is bounded, but GC and allocator operations remain synchronous; no latency
upper bound is claimed. These checks do not establish whole-OTP compatibility
or other platform coverage. See the [validation evidence](docs/baselines/2026-10-13-base64-list-decode/README.md).

## Runtime input-domain note: Unicode lists (2026-10-17)

On macOS ARM64 with OTP 29, `list_to_atom([4294967361])` raises `badarg`;
Nera now agrees instead of truncating the value to `A`. Shared string conversion
also deliberately rejects malformed numeric lists: OTP 29 returns `1` for
`list_to_integer([4294967345])`, while Nera raises `badarg` because the element
is outside Unicode's domain. Valid numeric strings are unchanged. This scoped
observation does not change the project-level verdicts above.

Reproduce on OTP with `erl +S 1 -noshell -eval
'io:format("~p~n",[list_to_integer([4294967345])]),halt().'`; the Nera regression is
`nera test unicode_integer_scalar_domain -j 1 --timeout 30`. See the
[Unicode/materialization report](docs/baselines/2026-10-17-unicode-binary-materialization/README.md)
for the recorded version, tests, raw observations and performance limits.

## Runtime input-domain note: binary lists and ETF counts (2026-10-17)

On macOS ARM64, `binary_to_list_domain` and `etf_container_bounds` pass on
OTP 29 / ERTS 17.0.5. Nera rejects partial bitstrings in `binary_to_list/1`
and checks impossible ETF container counts before reserving memory. The
fixtures also cover valid byte-aligned conversions and minimal/empty ETF
containers; this is scoped evidence, not whole-ETF compatibility. Reproduce
with `nera test binary_to_list_domain etf_container_bounds -j 1 --timeout 30`;
see the [validation report](docs/baselines/2026-10-17-binary-list-etf-bounds/README.md)
for OTP commands, allocation evidence and performance limitations.

## Map iteration order — 2026-11-12

`maps:to_list/1`, `keys/1`, `values/1` (and so `fold`, `iterator`, `map`,
`filter`), `~w`/`~p` printing and `term_to_binary/1` now visit a map of up to
32 keys in ascending key order, as BEAM's flat maps do, instead of insertion
order. Non-atom keys follow Erlang term order and match BEAM exactly
(`tests/map_iteration_order.erl`, run on both). Atom keys could still differ:
BEAM orders them by atom-table index, which depends on the order in which
erlc and the loader first saw each atom. Nera originally registered them in
source order. On the Cowlib
2.22.0 example (`examples/cowlib_demo`) this fixes the HTTP/2 SETTINGS frame
order, while the `set-cookie` attribute order, the HTTP/2 pseudo-header order
and several printed map orders still differ from OTP 29.1.2. Maps of 33 or
more keys iterate in insertion order; BEAM uses hash order there.

Since 2026-12-02, 32 atoms that are built into Nera's runtime and that BEAM
has before it loads a program, such as `false`, `true`, `error`, `undefined`
and `ok`, iterate in the order OTP 29.1.2 gives them among themselves:
`maps:keys(#{true => 1, false => 2})` is `[false, true]` on both
(`tests/map_builtin_atom_order.erl`, run on both). Natively they still come
before every other atom, while BEAM places some of its own atoms, such as
`timeout`, between them: `#{timeout => 1, normal => 2}` lists `timeout` first
on BEAM and `normal` first natively.

Small map literals now register newly seen atom keys in name order among
those keys. On macOS arm64, native Nera and OTP 29.1.2 both list
`#{zeta => 1, alpha => 2, mid => 3}` as `alpha`, `mid`, `zeta` in
`maps:keys/1`, `maps:to_list/1`, the default iterator and `~p` output.
[`map_user_atom_order.erl`](tests/map_user_atom_order.erl) also checks
construction from pairs with the same keys, preservation of previously seen
atoms, and first-creation order for runtime-created atoms. Run it with
`nera test map_user_atom_order` or the [OTP command](tests/README.md#user-atom-keys-in-small-maps).
This does not reproduce BEAM's full atom loading order or its hash-map order.
On the same platform and OTP version, the Cowlib 2.22.0 canonical demo
comparison (`python3 scripts/test-cowlib-demo.py`) still reports its two
known byte-order differences: `cookie.setcookie` and
`http.merge_pseudo_headers`. All other lines match.

## OTP coverage — 2027-01-02

A release build of main `3adc57f9` was measured on macOS arm64 with OTP 29
using `scripts/otp_coverage.py` and the pinned corpus. This run includes the
SQL and fast_xml parse transforms and the record wildcard fix. The static
check scanned 41 libraries without parse errors: 349 of 1,432 probed OTP
functions were missing, 14 libraries resolved fully, and none stopped before
the call check. The 2027-01-01 run reported 382 missing and 13 libraries
resolved; this run's code is main `3adc57f9`, and this measurement changed no
code, so the difference is not explained here.

| Tier | Missing functions, 2026-12-27 | Now | Libraries needing it now |
| --- | ---: | ---: | ---: |
| A stdlib data | 0 | 0 | 0 |
| B core BIFs and runtime | 26 | 0 | 0 |
| C behaviours and logger | 6 | 0 | 0 |
| D files and sockets | 0 | 0 | 0 |
| E1 crypto | 21 | 0 | 0 |
| E2 public_key | 30 | 0 | 0 |
| E3 ssl | 30 | 0 | 0 |
| F NIF loading | 1 | 1 | 6 |
| T tooling | 147 | 207 | 17 |
| X distribution | 28 | 27 | 8 |
| Y other OTP apps | 115 | 114 | 6 |

The 2026-12-27 column is the last per-tier table on record; the 2026-12-31 and
2027-01-01 runs did not restate tiers. Tier T grew because the fast_xml
generator (`fxml_gen.erl`) is now checked rather than excluded, so its tooling
calls are counted. Tier T has missing calls in 17 libraries.

Ejabberd reaches its call check and has 158 missing calls, in tiers T, X and Y.
Tier B has none now. Nera's `ejabberd_sql_pt` transform is applied, and the
check no longer stops at `sql__mark_/1`. Fast_xml has 91 missing functions in
tiers F and T, including generator tooling such as `beam_lib` and
`erl_syntax`. Its transform module `fxml_gen_pt.erl` stays excluded; the
parse transform itself is implemented by Nera. Static resolution is not a
claim that either library runs.

## OTP coverage — 2027-01-01

A release build that accepts a record wildcard in a construction that names
every field, as OTP 29 does, was measured on macOS arm64 with OTP 29 using
`scripts/otp_coverage.py` and the same pinned corpus. The totals match the
2026-12-31 run: 382 of 1,432 probed OTP functions missing and 13 of 41
libraries fully resolved. No library stops before the call check now, against
one on 2026-12-31.

`nera check` no longer stops ejabberd at `ejabberd_router_multicast.erl`, whose
match specification heads such as
`#route_multicast{pid = Pid, domain = LDomain, _ = '_'}` name both fields of
the record. It reaches the call check: all 594 errors it reports are
unresolved or undefined function calls. Ejabberd's 172 missing calls are in
tiers B, T, X and Y. The same wildcard in a pattern is still an error, as in
OTP; `crates/nera/tests/record_wildcard_otp.rs` compares both uses with OTP
29's `erlc`. Fast_xml's `fxml_gen.erl` is unchanged at 93 missing functions.
Static resolution is not a claim that either library runs.

## OTP coverage — 2026-12-31

A release build with the SQL and fast_xml parse transforms was measured on
macOS arm64 with OTP 29 using `scripts/otp_coverage.py` and the pinned corpus.
The static check scanned 41 libraries without parse errors: 382 of 1,432
probed OTP functions were missing, 13 libraries resolved fully, and one
stopped before the call check. These counts are not directly comparable with
the 2026-12-27 run because the fast_xml generator is now included.

Ejabberd gets past its SQL markers but stops at `ejabberd_router_multicast.erl`
with `error: '_' initializes no omitted fields`; its 172 reported missing calls
are incomplete. OTP 29 accepts the corresponding fully specified record with a
wildcard initializer. Fast_xml's `fxml_gen.erl` reaches the call check with
93 missing functions, including generator tooling such as `beam_lib:chunks/2`
and `erl_syntax` functions. Its transform implementation module remains
excluded; its tooling dependencies are outside this generator check. Static
resolution is not a claim that either library runs.

## OTP coverage — 2026-12-27

This measures which OTP calls 41 widely used Erlang libraries make and how
`nera check` resolves them. The measured build is main `dc186ac2` with this coverage script; release
build, macOS arm64, OTP 29. The libraries are the pinned commits in
`scripts/otp-coverage/corpus.txt`; reproduce with `scripts/otp_coverage.py`,
a manual step that fetches them from GitHub into a folder outside the checkout.

It counts static calls in each library's `src/` tree: remote calls, `fun M:F/A`
references and auto-imported BIFs. Behaviour callbacks are excluded. A call is
**missing** when `nera check` reports it unresolved or not defined. The check
runs nothing, so this is not runtime compatibility.

Each library is checked the way its own build sees it. Its defines are passed
as `-D`, its ASN.1 sources are compiled with erlc first, an umbrella app is
checked on its own with its own include folder first, and application names
come from `.app.src`, `.app`, the erlang.mk `PROJECT` and umbrella apps. Header
dependencies are linked but not counted. Two build-time generator modules of
fast_xml are left out, and the report lists them with their reasons.

### Comparison

| Measure | 2026-12-25 (`bfc65401`) | NERA-730 (`b2a07391`) | Now (`dc186ac2`) |
| --- | ---: | ---: | ---: |
| Probed OTP functions | 1,433 | 1,433 | 1,368 |
| Missing in `nera check` | 1,013 | 466 | **404** |
| Libraries fully resolved | 3 of 41 | 8 of 41 | **8 of 41** |
| Libraries stopped before the call check | 12 of 41 | 6 of 41 | **1 of 41** |

The probed set is smaller than before (1,368 against 1,433) because the two
excluded fast_xml modules and the ejabberd and emqtt defines change which calls
the scan sees. The missing counts are therefore not a call-for-call comparison.

| Tier | 2026-12-25 | NERA-730 | Now |
| --- | ---: | ---: | ---: |
| A stdlib data | 274 | 0 | 0 |
| B core BIFs and runtime | 136 | 27 | 26 |
| C behaviours and logger | 78 | 6 | 6 |
| D files and sockets | 92 | 0 | 0 |
| E crypto and TLS | 81 | 81 | E1 crypto 21, E2 public_key 30, E3 ssl 30 |
| F NIF loading | 1 | 1 | 1 |
| T tooling | 208 | 208 | 147 |
| X distribution | 28 | 28 | 28 |
| Y other OTP apps | 115 | 115 | 115 |

Tier E is split into crypto (E1), public_key (E2) and ssl (E3) from this
rerun on; the earlier runs counted it as one tier.

What changed since NERA-730:

- Cowboy no longer stops on `cowlib/include/cow_inline.hrl`. It has 5 missing
  calls, in tiers E3 and T.
- emqtt no longer stops on `quicer.hrl`, because its own build defines
  `BUILD_WITHOUT_QUIC`. It has 9 missing calls, in tiers E2 and E3.
- xmpp no longer stops on `XmppAddr.hrl`, because its ASN.1 source is compiled
  first. It has 19 missing calls.
- OpenTelemetry resolves its own apps with their own include folders. It has 7
  missing calls, in tiers B and Y.
- ejabberd no longer stops on `ALL_DEFS`. It then stopped on `sql__mark_/1`,
  which the `ejabberd_sql_pt` parse transform generates. At this measurement
  Nera did not run that transform, so ejabberd's 186 missing calls were not
  complete; Nera has run it since 2026-12-31 (see that section).
- fast_xml's generator modules are excluded, and its check runs with 6 missing
  calls.

The tiers group the missing calls by the parts that would resolve them. Parts
A to E are the missing standard library, core runtime, behaviours, files and
sockets, and TLS. A library's calls can span several tiers.

### Tiers

| Tier | Missing functions | Libraries needing it |
| --- | ---: | ---: |
| A stdlib data | 0 | 0 |
| B core BIFs and runtime | 26 | 14 |
| C behaviours and logger | 6 | 1 |
| D files and sockets | 0 | 0 |
| E1 crypto | 21 | 6 |
| E2 public_key | 30 | 9 |
| E3 ssl | 30 | 11 |
| F NIF loading | 1 | 6 |
| T tooling | 147 | 17 |
| X distribution | 28 | 9 |
| Y other OTP apps | 115 | 7 |

Libraries fully resolved once each tier and the ones before it are done:

| Through tier | Libraries resolved |
| --- | ---: |
| A stdlib data | 10 |
| B core BIFs and runtime | 11 |
| C behaviours and logger | 11 |
| D files and sockets | 11 |
| E1 crypto | 11 |
| E2 public_key | 14 |
| E3 ssl | 18 |
| F NIF loading | 20 |
| T tooling | 28 |
| X distribution | 34 |
| Y other OTP apps | 41 |

### Excluded build-time modules

| Library | Module | Reason |
| --- | --- | --- |
| processone_fast_xml | src/fxml_gen.erl | build-time code generator; it uses the fxml_gen_pt parse transform, which nera did not run at this measurement (tier T). Since 2026-12-31 it is checked, not excluded (see that section) |
| processone_fast_xml | src/fxml_gen_pt.erl | parse transform of the build-time generator; nera did not run it at this measurement (tier T). It stays excluded since 2026-12-31 |

### Libraries

Each library's missing count comes from the union check. The `nera check`
column is the library's own run, one per umbrella app for umbrella repositories.

| Library | OTP functions | Missing | Tiers with missing calls | `nera check` | First blocker |
| --- | ---: | ---: | --- | --- | --- |
| DeadZen_goldrush | 85 | 22 | B, T | unresolved (exit 1) | - |
| Nordix_eredis | 72 | 2 | E3 | unresolved (exit 1) | - |
| beam-telemetry_telemetry | 37 | 0 | - | clean (exit 0) | - |
| benoitc_erlang-idna | 38 | 0 | - | clean (exit 0) | - |
| benoitc_hackney | 265 | 22 | E2, E3, T | unresolved (exit 1) | - |
| benoitc_mimerl | 1 | 0 | - | clean (exit 0) | - |
| benoitc_unicode_util_compat | 21 | 0 | - | clean (exit 0) | - |
| certifi_erlang-certifi | 21 | 1 | E2 | unresolved (exit 1) | - |
| davisp_jiffy | 28 | 4 | F, Y | unresolved (exit 1) | - |
| deadtrickster_ssl_verify_fun.erl | 19 | 2 | E2 | unresolved (exit 1) | - |
| devinus_poolboy | 37 | 0 | - | clean (exit 0) | - |
| elli-lib_elli | 98 | 9 | E3, X | unresolved (exit 1) | - |
| emqx_emqtt | 135 | 9 | E2, E3 | unresolved (exit 1) | - |
| epgsql_epgsql | 112 | 7 | E1, E3 | unresolved (exit 1) | - |
| eproxus_meck | 98 | 19 | B, T, X | unresolved (exit 1) | - |
| erlang-lager_lager | 196 | 6 | B, T | unresolved (exit 1) | - |
| erlware_erlware_commons | 154 | 7 | T | unresolved (exit 1) | - |
| ferd_recon | 133 | 15 | B, T, X | unresolved (exit 1) | - |
| inaka_worker_pool | 84 | 1 | B | unresolved (exit 1) | - |
| jlouis_fuse | 43 | 0 | - | unresolved (exit 1) | - |
| mochi_mochiweb | 245 | 48 | B, E1, E3, T, Y | unresolved (exit 1) | - |
| mysql-otp_mysql-otp | 97 | 4 | E2, E3 | unresolved (exit 1) | - |
| ninenines_cowboy | 117 | 5 | E3, T | unresolved (exit 1) | - |
| ninenines_cowlib | 99 | 0 | - | clean (exit 0) | - |
| ninenines_gun | 142 | 13 | E2, E3, T | unresolved (exit 1) | - |
| ninenines_ranch | 188 | 33 | E3, T, X | unresolved (exit 1) | - |
| open-telemetry_opentelemetry-erlang | 205 | 7 | B, Y | unresolved (exit 1) | - |
| potatosalad_erlang-jose | 165 | 44 | E1, E2 | unresolved (exit 1) | - |
| processone_cache_tab | 70 | 6 | B, F, X | unresolved (exit 1) | - |
| processone_ejabberd | 753 | 186 | B, E1, E2, E3, T, X, Y | stopped (exit 1) | error: function 'sql__mark_/1' is undefined |
| processone_fast_xml | 45 | 6 | B, F, T | unresolved (exit 1) | - |
| processone_fast_yaml | 24 | 1 | F | unresolved (exit 1) | - |
| processone_p1_utils | 195 | 38 | B, C, E1, T, X, Y | unresolved (exit 1) | - |
| processone_stringprep | 4 | 1 | F | unresolved (exit 1) | - |
| processone_xmpp | 155 | 19 | B, E1, E2, F, T, Y | unresolved (exit 1) | - |
| processone_yconf | 86 | 0 | - | unresolved (exit 1) | - |
| proper-testing_proper | 353 | 27 | B, T, X | unresolved (exit 1) | - |
| sile_jsone | 43 | 0 | - | clean (exit 0) | - |
| talentdeficit_jsx | 36 | 0 | - | clean (exit 0) | - |
| uwiger_gproc | 146 | 13 | T, X, Y | unresolved (exit 1) | - |
| uwiger_parse_trans | 139 | 58 | B, T | unresolved (exit 1) | - |

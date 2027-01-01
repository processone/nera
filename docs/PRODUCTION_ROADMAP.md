# Production readiness roadmap

Nera is not ready for production. The first target is **one guarded internal
service on a single Linux x86-64 node**, with Erlang/OTP on BEAM kept as the
fallback. Qualifying that service is estimated at **6–10 engineer-weeks**.
The gates below are in priority order, but some work can overlap. The estimate
excludes Cowboy, Poolboy, native TLS, clustering and durable state. New
correctness defects or missed performance budgets can extend it. Keep BEAM
serving until all four gates pass for the chosen service.

## Pilot gates, in order

| Gate | Effort | What must pass |
| --- | ---: | --- |
| 1. Runtime correctness | 2–4 engineer-weeks | Repeated comparisons with BEAM agree on reachable timeouts, restarts, monitors, TCP close/reset and orderly shutdown, with no unexplained hangs or retained sockets. Fix the late-reply difference or show that the service cannot reach it. Require evidence that tests complete the intended work, not just exit zero. |
| 2. Service parity and reliability | 2–4 engineer-weeks | Pin one service, its source dependencies and its reference OTP version. Compare representative and malformed inputs, faults and restart behavior against BEAM. Pass targeted fuzzing and a soak of at least 24 hours with connection churn and load bursts, without wrong results, unexplained crashes, hangs or unbounded growth. |
| 3. Performance budgets | 1–2 engineer-weeks | Agree on service-specific throughput, p99 latency, peak and steady RSS, and CPU budgets. Measure the same pinned service on Nera and BEAM on Linux under ordinary load and bursts. This is a measurement estimate, not time to optimize a budget miss. |
| 4. Deploy and roll back | 1–2 engineer-weeks | Record checksums and runtime dependencies for the exact artifact. Install it on a clean target without BEAM, verify startup, health and crash reporting, exercise graceful restart, and demonstrate rollback to a working BEAM deployment. |

## OTP coverage track

Standard OTP coverage is a separate track. It is not a pilot gate, and the
pilot estimate above excludes it. Parts 1 to 7 of the track are merged. The
measured gap on Nera main `a013a2d7` (NERA-910 landed) is 382 of 1,432
probed OTP functions called by the 41 widely used Erlang libraries. That is down
from 404 of 1,368 on 2026-12-27 and 1,013 of 1,433 on 2026-12-25. 13 of the 41
libraries resolve fully, up from 8 on 2026-12-27, and no library stops before
the call check: ejabberd now reaches it, with 172 missing calls in tiers B, T, X
and Y. The per-library tables in the [coverage report](../COMPATIBILITY.md#otp-coverage--2026-12-27)
still hold the 2026-12-27 run; this page does not refresh them.

The next work is the plan from NERA-730, in these parts:

| Plan part | Work | Measured gap it closes |
| --- | --- | --- |
| 1. Defines and includes | `-D` defines, own-app include order, triple-quoted strings | ejabberd's `ALL_DEFS` and triple-quoted strings; emqtt's optional QUIC header; merged (NERA-734) |
| 2. Coverage script and docs | App links from each app's files, umbrella apps checked one at a time, corpus fields for defines, ASN.1 and excluded modules, tier E split | Cowboy, Ranch, gun and Cowlib include stops; xmpp's generated header; fast_xml's build generator |
| 3. Cowboy startup | Application specs and nested ETS patterns | Cowboy's runtime start |
| 4. TCP port and active N | Port option and active N in the shared socket code; careful review | Cowboy's listener and socket option gaps |
| 5. Cowboy hello test | Plain-HTTP hello after parts 3 and 4 | Cowboy end to end |
| 6. Crypto | 21 crypto functions on one backend, aws-lc-rs; careful review | 21 tier E1 functions in 6 libraries |
| 7. public_key | 30 public_key functions after part 6 | 30 tier E2 functions in 9 libraries |
| 8. TLS client | 24 ssl functions after parts 4, 6 and 7; careful review | 30 tier E3 functions in 11 libraries, client side |
| 9. TLS server | 6 ssl functions after parts 5 and 8 | The rest of tier E3 |

The ejabberd SQL parse transform and fast_xml's generator parse transform were
rebuilt in Rust (NERA-744), so they are no longer backlog. One backlog part is
filed and not started: the 33 tier B and C leftovers in 14 libraries (careful
review, NERA-743). Parts 1 to 9 are estimated at 12.5 to 21.5 engineer-weeks.
The backlog estimate of 4 to 7 engineer-weeks was set before the transform
rebuild landed and has not been re-estimated. Tier T, and tiers X and Y beyond
these parts, stay unplanned. Each part reruns the measurement and quotes
the delta.

## Where things stand

- **Runtime:** The late-reply difference is fixed for finite local `gen_server`
  calls. A timed-out call now revokes its reply alias, so a standard late reply
  no longer reaches the caller's mailbox ([ebafdb79](https://github.com/processone/nera/commit/ebafdb793408943c04586137bd1fd9ff58f61907),
  shipped in 0.1.2). The [late-reply probe](baselines/2026-10-10/late_reply_probe.erl)
  documents the October 2026 reproduction. The [passive TCP EOF fix](https://github.com/processone/nera/commit/baf1d9b48ede7d961b8329ffb5666d19187b2311)
  passed the clean FIN and echo half-close retests, and the reset socket leak
  is fixed: the strict echo matrix now shows no extra sockets after resets.
- **Gate 1 (runtime correctness) passed on Linux x86-64.** The strict passive echo matrix passed
  72 of 72 batches against BEAM on main at `af539c3`, the v0.1.2 commit. The
  run used an Ubuntu 26.04 guest with 4 vCPUs and 8 GiB under Hyper-V on a
  Windows host, not WSL2. The slowest same-port restart took 4.1 ms against the
  150 ms limit, and every one-second socket check showed zero extra sockets.
  A CI job also ran on the host during the run; no restart came near the limit.
  Runtime changes made after that commit (`3c92cd04` and
  `a5a3edf2`, which report a peer reset that a local close follows) were covered
  by a Gate 1 rerun on `2ed8c73`, at 4 and 1 schedulers, which passed as part of
  Gate 2 (NERA-760).
  Runtime changes after `2ed8c73` have no Gate 1 rerun. The echo workload does
  not use timed `gen_server` calls. Neither it nor the earlier Redis and
  OneCached benchmarks qualify a production service.
- **Gate 2 passed on `2ed8c73`.** That commit includes the binary GC fix
  (NERA-759). Two fresh Ubuntu 26.04 guests on a Windows host (4 vCPUs, OTP
  27.3.4.6 / ERTS 15.2.7.4) ran a locked build with Rust 1.100.0. Each guest ran
  10,000 wire and 2,000 lifecycle fuzz seeds. The harness caught all 6 planted
  bugs in each guest and recorded 0 confirmed differences. Seeds 7375 and 7544
  were not comparable, as in earlier runs. Each engine then ran a 24-hour soak
  with connection churn and bursts: 0 wrong bytes in 8.66 million connections,
  0 late replies, 0 unexplained exits, and 1,440 of 1,440 restarts. Nera's
  memory rule passed: the slope over hours 2 to 24 was -0.009 MiB/h (limit 0.5),
  and the last-4-hour peak was 0.979 of the hours 2 to 6 peak (limit 1.1). Its
  resident memory stayed near 36 MiB. The same rule failed on the run before
  the fix (NERA-695: 8.765 MiB/h and 1.655). The soak's native `echo_server` has
  SHA-256 `2c2bf286d9d138106b51efe2a391aa39489ff7e4b8802a4dc5e4b4581d4e2a68`
  (NERA-760).
- **Gate 3 passed the agreed service-fit budgets on the same artifact.**
  The [performance harness](../examples/echo_gate.md#performance-the-gate-3-harness)
  ran the Gate 2 artifact against BEAM with its defaults: 5 runs of 60 s per
  engine, all 10 runs valid. The host was WSL2 Ubuntu 26.04.1 on a Windows
  host, with 16 vCPUs and OTP 27.3.4.6 / ERTS 15.2.7.4. An orphaned BEAM process
  from an earlier task used about 0.3 core during the run, and the first attempt
  was aborted and rerun. Medians:

  | Measure | BEAM | Nera | Nera / BEAM |
  | --- | ---: | ---: | ---: |
  | Closed-loop throughput, echoes/s (higher is better) | 131,655 | 121,022 | 0.92 |
  | Closed-loop p50, ms | 0.484 | 0.375 | 0.78 |
  | Closed-loop p99, ms | 0.732 | 2.307 | 3.15 |
  | Ordinary-load p50, ms | 0.492 | 0.197 | 0.40 |
  | Ordinary-load p99, ms | 47.943 | 0.326 | 0.007 |
  | Peak RSS, MiB | 82.3 | 180.4 | 2.19 |
  | Steady RSS under ordinary load, MiB | 70.6 | 21.2 | 0.30 |
  | CPU under ordinary load, cores | 0.830 | 0.351 | 0.42 |
  | Bulk stream, MiB/s (higher is better) | 201.3 | 440.4 | 2.19 |

  Nera wins on CPU, steady memory, ordinary-load latency and bulk streams. It
  trails on peak memory, closed-loop throughput and closed-loop p99. BEAM's
  48 ms ordinary p99 comes from 4 KiB echoes. At 512 and 1,024 bytes the two
  engines' p99 values are close; the service-fit p99 budget uses an absolute
  limit. BEAM's client used nearly a full core, so its closed-loop numbers
  are a floor.
  The [service-fit budgets](../examples/echo_gate.md#gate-3-service-fit-budgets)
  pass on these five valid runs per engine. Nera used about 164 KiB per open
  connection against about 7.5 KiB on BEAM after a 64 KiB echo.
- **Gate 4 passed for the same artifact.** The [deploy and rollback kit](../examples/echo_gate.md#deploy-and-roll-back-the-gate-4-kit)
  packaged the Gate 2 `echo_server` from `9aeeddf2`. The binary was not
  rebuilt; its digests matched the metadata retained from Gate 2. The checker
  ran unprivileged on a clean Ubuntu 24.04.5 LTS x86-64 guest with no BEAM, no
  Nera compiler and loopback-only networking. All 14 steps passed, with exit 0
  and `deploy_complete`: the clean-target, manifest and tamper checks; install;
  native health; restart and crash recovery on both engines; rollback to BEAM
  and back; and stop. The checker read the expected SHA-256 from the running
  executable after each restart and crash. The tested bundle's SHA-256 is
  `39fecadc233b43e7e5dda38a71f579803f61a7ff565e4c424c53050a0470a6c9`.
  Two limits apply. The restart checks test the kit's documented supervisor
  restart, not a drain on SIGTERM. The guests ran under software emulation, so
  these results are functional, not performance measurements.

All four gates now have results, but for the echo example, not the chosen
service. Gates 1 to 4 still need to run on the chosen pinned service before
Nera qualifies. Keep BEAM serving until then.
- **Libraries:** The merged native type resolution fix brings Cowlib 2.22.0
  from 31/32 to **32/32 PropEr properties** on Linux x86-64, matching the BEAM
  verdicts with PropEr 1.5.0. That includes the formerly blocked `iolist()`
  property. The 25-module Cowlib smoke and Thoas 1.2.1 JSON results are also
  scoped passes, not general compatibility. See the [recorded property results](../tests/integration/proper/native-type-results.md#cowlib-property-run)
  and the [compatibility report](../COMPATIBILITY.md).
- **Platforms and packaging:** The [assessment CI run](https://github.com/processone/nera/actions/runs/48961152615)
  passed native suites on Linux x86-64 and macOS arm64, plus the Linux x86-64
  install smoke. Linux arm64 and macOS x86-64 were cross-built, not qualified by
  execution. The unsuffixed [v0.1.2 release](https://github.com/processone/nera/releases/tag/v0.1.2),
  published on December 20, 2026, adds an unsigned Windows x64 MSVC ZIP. The
  release workflow runs its package checks before it publishes. Earlier
  releases, including [v0.1.1](https://github.com/processone/nera/releases/tag/v0.1.1),
  remain experimental. A passing install smoke is not proof of service readiness.

For the supported language and OTP subset, see [Known limits](KNOWN_LIMITS.md)
and the [project baseline](PROJECT_STATUS.md).

## Proposed v0.2.0 preparation milestones

The [release target](../.github/release-target.json) routes future pull requests
to `0.2.0`, separate from the published 0.1.2 release. That routing does not
commit to a v0.2.0 release. The v0.2.0 track is experimental; the public
announcement still waits for plain-HTTP Cowboy. The sequence below is separate
from the four Linux pilot gates and does not set a release date.

1. **Identify a distinct experimental scope.** Count only changes beyond the
   preceding maintenance cut. Defer v0.2.0 if there is no distinct, validated delta. Record
   what ships, what stays out, the validation targets and required evidence in
   the [v0.2.0 GitHub milestone](https://github.com/processone/nera/milestone/2).
2. **Close only in-scope blockers.** If Linux echo qualification is in scope,
   finish the existing [forced-stop restart investigation](../examples/echo_gate.md#check-worker-loss-local-stop-and-restart).
   Qualify Cowboy over plain HTTP before a separate public announcement.
   The finite local `gen_server` late-reply difference is fixed in 0.1.2;
   document the remaining alias limits in [known limits](KNOWN_LIMITS.md).
3. **Prepare the release candidate.** Write versioned release notes and update
   [known limits](KNOWN_LIMITS.md) and installation guidance. Follow the
   [release process](RELEASE.md#how-to-create-a-release) to identify or create
   the next milestone, then prepare the CLI and editor plugin version bumps
   together with the release target rollover.
4. **Validate the exact candidate before tagging.** Run the locked source checks
   on the candidate commit. Compile, link and run a smoke program using the
   unpacked archives on each advertised target. Cross-builds alone do not
   qualify a target. Verify any plugin artifacts included in the release and
   make any unverified platforms explicit.

## Later compatibility steps

- **Cowboy over plain HTTP — 4–8 additional engineer-weeks (original estimate).**
  The pinned plain-HTTP hello now starts, handles requests and stops its
  listener on macOS arm64, compared with BEAM; the same program also serves
  it over HTTPS. See the
  [scoped result](../COMPATIBILITY.md#cowboy-plain-http-and-https-hello--2026-12-29).
  The remaining qualification includes broader HTTP/1.1 behavior, error and
  shutdown paths, sustained load, and the advertised platforms. The original
  range has not been re-estimated after this first step. Full Cowboy
  compatibility and HTTP/2 remain outside it.
- **Poolboy — scoped lifecycle checked.** The
  [Poolboy 1.5.2 integration](../tests/integration/poolboy/README.md) passes
  checkout, overflow, worker failure and shutdown on native Nera and BEAM on
  macOS arm64. The original assessment's optional CI failure remains a
  historical result; this is not full upstream or cross-platform coverage.
- **Native TLS — qualification remains.** The client and server implement a
  scoped TLS 1.2/1.3 API. A local Nera/BEAM comparison exercises server socket
  handoff, client certificates, ALPN and the ClientHello pause, and the pinned
  Cowboy hello serves HTTPS through Ranch's `ssl` transport; this is not a
  production qualification. The gate still needs handshakes, certificate
  verification, socket ownership, errors and shutdown validated end to end,
  including real applications and supported platforms.

General OTP replacement is a multi-quarter effort with no credible delivery
date. Distribution and hot upgrades are separate work, not pilot gates.

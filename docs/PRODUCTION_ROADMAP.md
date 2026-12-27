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
measured gap on Nera `18ec9ac8` (NERA-734 on main `b2a07391`) is 404 of 1,368
probed OTP functions called by the 41 widely used Erlang libraries in the
[coverage report](../COMPATIBILITY.md#otp-coverage--2026-12-27), down from 1,013
of 1,433 on 2026-12-25. Eight libraries resolve fully, as they did on NERA-730,
and one, ejabberd, stops before the call check on a parse transform. The
[comparison](../COMPATIBILITY.md#comparison) has the three measurements side by
side.

The next work is the plan from NERA-730, in these parts:

| Plan part | Work | Measured gap it closes |
| --- | --- | --- |
| 1. Defines and includes | `-D` defines, own-app include order, triple-quoted strings | ejabberd's `ALL_DEFS` and triple-quoted strings; emqtt's optional QUIC header; approved, not yet merged |
| 2. Coverage script and docs | App links from each app's files, umbrella apps checked one at a time, corpus fields for defines, ASN.1 and excluded modules, tier E split | Cowboy, Ranch, gun and Cowlib include stops; xmpp's generated header; fast_xml's build generator |
| 3. Cowboy startup | Application specs and nested ETS patterns | Cowboy's runtime start |
| 4. TCP port and active N | Port option and active N in the shared socket code; careful review | Cowboy's listener and socket option gaps |
| 5. Cowboy hello test | Plain-HTTP hello after parts 3 and 4 | Cowboy end to end |
| 6. Crypto | 21 crypto functions on one backend, aws-lc-rs; careful review | 21 tier E1 functions in 6 libraries |
| 7. public_key | 30 public_key functions after part 6 | 30 tier E2 functions in 9 libraries |
| 8. TLS client | 24 ssl functions after parts 4, 6 and 7; careful review | 30 tier E3 functions in 11 libraries, client side |
| 9. TLS server | 6 ssl functions after parts 5 and 8 | The rest of tier E3 |

Two backlog parts are filed and not started: the 33 tier B and C leftovers in 14
libraries (careful review), and rebuilding ejabberd's SQL parse transform and
fast_xml's generator parse transform in Rust. Parts 1 to 9 are estimated at
12.5 to 21.5 engineer-weeks; the backlog adds 4 to 7. Tier T, and tiers X and Y
beyond these parts, stay unplanned. Each part reruns the measurement and quotes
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
  `a5a3edf2`, which report a peer reset that a local close follows) have not
  yet had a Gate 1 rerun. The echo workload does not use timed `gen_server`
  calls. Neither it nor the earlier Redis and OneCached benchmarks qualify a
  production service.
- **Gate 2 has not passed.** Differential fuzz campaigns have run on two Linux
  guests since December 23, 2026. The first run failed its rules and recorded
  642 confirmed differences. After harness and runtime fixes, the latest
  completed run left three: two descriptor-exhaustion seeds now marked not
  comparable, and one that a harness gap explains. A rerun on the current main
  was in progress when this was updated. No 24-hour soak has started.
- **Gate 3 has not run, and no budgets are agreed.** The [performance harness](../examples/echo_gate.md#performance-the-gate-3-harness)
  was rehearsed on a macOS arm64 host and on a GitHub-hosted Linux x86-64
  runner with fresh builds. The qualifying run must use the exact Gate 2 artifact.
- **Gate 4 has not run.** The [deploy and rollback kit](../examples/echo_gate.md#deploy-and-roll-back-the-gate-4-kit)
  passed a rehearsal on a GitHub-hosted Linux x86-64 runner: a clean container
  without BEAM, a fresh build of the echo service, rollback to an OTP 27.3.4.6
  release and back. The qualifying run must use the exact Gate 2 artifact.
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

- **Cowboy over plain HTTP — 4–8 additional engineer-weeks.** Qualify a
  working HTTP/1.1 listener through startup, request handling and shutdown.
  Dynamic supervision, socket and application APIs still block that scope.
  The pinned Cowboy/Ranch/Cowlib check failed with 70 missing calls, including
  18 TLS calls; it did not test server startup. See the
  [Cowboy analysis](../COMPATIBILITY.md#cowboy-analysis--2026-10-20). This
  estimate does not cover full Cowboy compatibility or HTTP/2.
- **Poolboy — scoped lifecycle checked.** The
  [Poolboy 1.5.2 integration](../tests/integration/poolboy/README.md) passes
  checkout, overflow, worker failure and shutdown on native Nera and BEAM on
  macOS arm64. The original assessment's optional CI failure remains a
  historical result; this is not full upstream or cross-platform coverage.
- **Native TLS — 6–12 engineer-weeks or more after plain HTTP.** Qualify
  handshakes, certificate verification, socket ownership, errors and shutdown
  end to end; adding `ssl` signatures alone would not meet this gate.

General OTP replacement is a multi-quarter effort with no credible delivery
date. Distribution and hot upgrades are separate work, not pilot gates.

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

## Where things stand

- **Runtime:** The [late-reply probe](baselines/2026-10-10/late_reply_probe.erl)
  still queued a timed-out `gen_server` reply on Nera that BEAM discarded in
  the Linux retest. The [passive TCP EOF fix](https://github.com/processone/nera/commit/baf1d9b48ede7d961b8329ffb5666d19187b2311)
  passed the clean FIN and echo half-close retests, but the reset probe still
  retained sockets on Nera where BEAM did not. The echo workload does not use
  timed `gen_server` calls. Neither it nor the earlier Redis and OneCached
  benchmarks qualify a production service. The service soak and clean-target
  rollback have not been demonstrated.
- **Libraries:** The merged native type resolution fix brings Cowlib 2.22.0
  from 31/32 to **32/32 PropEr properties** on Linux x86-64, matching the BEAM
  verdicts with PropEr 1.5.0. That includes the formerly blocked `iolist()`
  property. The 25-module Cowlib smoke and Thoas 1.2.1 JSON results are also
  scoped passes, not general compatibility. See the [recorded property results](../tests/integration/proper/native-type-results.md#cowlib-property-run)
  and the [compatibility report](../COMPATIBILITY.md).
- **Platforms and packaging:** The [assessment CI run](https://github.com/processone/nera/actions/runs/48961152615)
  passed native suites on Linux x86-64 and macOS arm64, plus the Linux x86-64
  install smoke. Linux arm64 and macOS x86-64 were cross-built, not qualified by
  execution. The experimental 0.1.2 candidate adds an unsigned Windows x64 MSVC
  ZIP. It requires separate native qualification and is not yet a published
  release. Earlier releases, including [v0.1.1](https://github.com/processone/nera/releases/tag/v0.1.1),
  remain experimental. A passing install smoke is not proof of service readiness.

For the supported language and OTP subset, see [Known limits](KNOWN_LIMITS.md)
and the [project baseline](PROJECT_STATUS.md).

## Proposed v0.2.0 preparation milestones

The [release target](../.github/release-target.json) routes future pull requests
to `0.2.0` independently of the 0.1.2 candidate. That routing neither publishes
0.1.2 nor commits to a v0.2.0 release. The v0.2.0 track is experimental; the public
announcement still waits for plain-HTTP Cowboy. The sequence below is separate
from the four Linux pilot gates and does not set a release date.

1. **Identify a distinct experimental scope.** Count only changes beyond the
   preceding maintenance cut. Defer v0.2.0 if there is no distinct, validated delta. Record
   what ships, what stays out, the validation targets and required evidence in
   the [v0.2.0 GitHub milestone](https://github.com/processone/nera/milestone/2).
2. **Close only in-scope blockers.** If Linux echo qualification is in scope,
   finish the existing [forced-stop restart investigation](../examples/echo_gate.md#check-worker-loss-local-stop-and-restart).
   Qualify Cowboy over plain HTTP before a separate public announcement.
   Resolve the timed `gen_server` late-reply difference if
   claiming parity; otherwise document it as an explicit limit.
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

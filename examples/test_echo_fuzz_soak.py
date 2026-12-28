"""Tests for the pure parts of check_echo_fuzz.py and check_echo_soak.py.

The fixtures are real data from the A8 WSL2 rehearsal (BEAM and Nera on OTP 27.3.4.6, Nera built from the
pinned runtime): client and service readings of wire and lifecycle seeds, and 10-second samples of
the service process from a 12-compressed-hour soak. `netem-recovery-misses.json` holds what the harness saw
at rule misses on netem-loss seeds on a GitHub-hosted runner. Run with
`python3 -m unittest discover -s examples -p 'test_echo_*.py'`.
"""

import copy
import json
from pathlib import Path
import re
import shutil
import socket
import subprocess
import sys
import tempfile
import threading
import time
import unittest
from unittest import mock

import check_echo_fuzz as fuzz
import check_echo_lifecycle as lifecycle
import check_echo_soak as soak

FIXTURES = Path(__file__).with_name("echo_fuzz_fixtures")


def results(corpus, seed):
    for item in json.loads((FIXTURES / "rehearsal-results.json").read_text()):
        if (item["corpus"], item["seed"]) == (corpus, seed):
            return item
    raise KeyError((corpus, seed))


def samples(engine):
    return [json.loads(line) for line in (FIXTURES / f"{engine}-service-samples.jsonl").read_text().splitlines()]


class Normalizer(unittest.TestCase):
    # Intent: NERA-690 task 1 asks for tests of the outcome normalizer on real rehearsal readings.
    def test_wire_outcomes_of_a_mixed_seed_match_on_both_engines(self):
        item = results("wire", 4)
        expected = {
            ("client", 0, "closed", "full"), ("client", 1, "closed", "full"),
            ("client", 2, "self_reset", "any"), ("client", 3, "eof", "full"),
            ("client", 4, "self_reset", "any"),
            ("service", "up"), ("sockets", "baseline"), ("close_wait", "none"),
        }
        for engine in fuzz.ENGINES:
            self.assertEqual(set(fuzz.normalize(item["results"][engine])), expected, engine)

    def test_bytes_a_resetting_client_saw_are_timing_not_outcome(self):
        item = copy.deepcopy(results("wire", 4)["results"]["nera"])
        client = next(c for c in item["clients"] if c["ending"] == "self_reset")
        before = set(fuzz.normalize(item))
        client["expected"], client["received"] = 4096, 1700
        self.assertEqual(set(fuzz.normalize(item)), before)

    def test_a_graceful_client_that_got_part_of_its_echo_is_a_different_outcome(self):
        item = copy.deepcopy(results("wire", 4)["results"]["nera"])
        client = next(c for c in item["clients"] if c["id"] == 0)
        client["received"] = 1262
        atoms = set(fuzz.normalize(item))
        self.assertIn(("client", 0, "closed", "partial"), atoms)
        self.assertNotIn(("client", 0, "closed", "full"), atoms)

    def test_wrong_bytes_and_leaked_sockets_are_outcomes(self):
        item = copy.deepcopy(results("wire", 4)["results"]["beam"])
        item["clients"][1]["prefix_ok"] = False
        item["service"]["sockets_after"] += 1
        item["service"]["close_wait"] = 2
        atoms = set(fuzz.normalize(item))
        self.assertIn(("client", 1, "wrong_bytes"), atoms)
        self.assertIn(("sockets", "leak"), atoms)
        self.assertIn(("close_wait", "present"), atoms)

    def test_lifecycle_outcomes_name_each_op(self):
        item = results("lifecycle", 3)
        atoms = {engine: set(fuzz.normalize(item["results"][engine])) for engine in fuzz.ENGINES}
        self.assertEqual(atoms["beam"], atoms["nera"])
        self.assertIn(("op", 8, "crash", "killed:crashed", False, "eof"), atoms["nera"])
        self.assertIn(("op", 12, "crash", "killed:crashed", False, "eof,eof"), atoms["nera"])
        self.assertIn(("op", 2, "kill_worker", "eof", False, ""), atoms["nera"])

    # Intent: NERA-692 harness fix, compare outcome rates so a rare outcome both engines can show is not a difference.
    def test_divergence_is_an_outcome_one_engine_shows_far_more_often(self):
        counts = {"beam": {("client", 1, "eof", "full"): 21, ("sockets", "leak"): 21},
                  "nera": {("client", 1, "eof", "full"): 21, ("sockets", "baseline"): 21}}
        runs = {"beam": 21, "nera": 21}
        self.assertEqual(fuzz.divergent_atoms(counts, runs),
                         {"beam_only": [("sockets", "leak")], "nera_only": [("sockets", "baseline")]})

    def test_a_rare_outcome_both_engines_show_is_not_a_difference(self):
        # The reruns of seeds with a lost reset held an extra socket in 5 of 148 runs on each engine.
        self.assertFalse(fuzz.rate_exceeds(5, 148, 5, 148))
        self.assertFalse(fuzz.rate_exceeds(2, 21, 0, 21))
        self.assertTrue(fuzz.rate_exceeds(7, 21, 0, 21))
        self.assertFalse(fuzz.rate_exceeds(0, 21, 21, 21))

    def test_runs_where_a_worker_failed_do_not_count_for_that_engine(self):
        good = results("wire", 4)["results"]
        failed = {"beam": {"corpus": "wire", "engine": "beam", "seed": 4, "harness_error": "boom"},
                  "nera": good["nera"]}
        counts, runs = fuzz.count_runs([good, failed])
        self.assertEqual(runs, {"beam": 1, "nera": 2})
        self.assertEqual(max(counts["nera"].values()), 2)

    def test_one_race_on_many_seeds_has_one_shape(self):
        self.assertEqual(fuzz.atom_shape(("op", 3, "stop", "normal:peer_reset", False, "")),
                         fuzz.atom_shape(("op", 17, "stop", "normal:peer_reset", False, "")))


class ResetThenStop(unittest.TestCase):
    # Intent: the captain relaxed Gate 2 only for a stop that directly follows a reset (NERA-697),
    # on seed 36 of the NERA-695 lifecycle fuzz, where BEAM read peer_reset and Nera drained.
    def readings(self):
        return json.loads((FIXTURES / "reset-then-stop-seed-36.json").read_text())

    def test_either_stop_reason_after_a_reset_is_one_outcome(self):
        readings = self.readings()
        atoms = {engine: set(fuzz.normalize(readings[engine])) for engine in fuzz.ENGINES}
        self.assertEqual(atoms["beam"], atoms["nera"])

    # Intent: the captain's "diagnose 867" (NERA-695 lifecycle seed 867, 1 scheduler): the minimal script
    # is reset, a half_close of a client that no longer exists (skipped), then stop.
    def test_a_skipped_step_between_a_reset_and_the_stop_does_not_hide_the_reset(self):
        readings = json.loads((FIXTURES / "reset-skipped-stop-seed-867.json").read_text())
        self.assertEqual([s["outcome"] for s in readings["beam"]["trace"]][-2:], ["skipped", "normal:peer_reset"])
        atoms = {engine: set(fuzz.normalize(readings[engine])) for engine in fuzz.ENGINES}
        self.assertEqual(atoms["beam"], atoms["nera"])

    def test_a_stop_not_directly_after_a_reset_keeps_its_reason(self):
        readings = self.readings()
        for engine in fuzz.ENGINES:
            for step in readings[engine]["trace"]:
                if step["op"] == "reset":
                    step["op"] = "exchange"
        atoms = {engine: set(fuzz.normalize(readings[engine])) for engine in fuzz.ENGINES}
        self.assertNotEqual(atoms["beam"], atoms["nera"])

    def test_other_stop_reasons_after_a_reset_still_differ(self):
        readings = self.readings()
        readings["nera"]["trace"][-1]["outcome"] = "normal:interrupted"
        atoms = {engine: set(fuzz.normalize(readings[engine])) for engine in fuzz.ENGINES}
        self.assertNotEqual(atoms["beam"], atoms["nera"])


class Rules(unittest.TestCase):
    # Intent: the per-engine rules of the card, checked on real readings.
    def test_real_clean_runs_break_no_rule(self):
        for corpus, seed in (("wire", 1), ("wire", 4), ("wire", 7), ("lifecycle", 2)):
            item = results(corpus, seed)
            for engine in fuzz.ENGINES:
                self.assertEqual(fuzz.failed_rules(item["results"][engine], item), {}, (corpus, seed, engine))

    def test_half_closed_client_must_get_every_byte_then_eof_when_no_fault_was_injected(self):
        item = results("wire", 4)
        short = copy.deepcopy(item["results"]["nera"])
        client = next(c for c in short["clients"] if c["half_closed"])
        client["received"] = client["expected"] - 1
        self.assertEqual(list(fuzz.failed_rules(short, item)), ["half_close_complete"])
        faulty = {**item, "netem": {"loss": 1.0, "delay_ms": 10, "jitter_ms": 5, "reorder": False}}
        self.assertEqual(fuzz.failed_rules(short, faulty), {})

    def test_a_leaked_socket_or_close_wait_fails_sockets_baseline(self):
        item = results("wire", 4)
        leak = copy.deepcopy(item["results"]["nera"])
        leak["service"]["sockets_after"] = leak["service"]["sockets_before"] + 1
        self.assertEqual(list(fuzz.failed_rules(leak, item)), ["sockets_baseline"])
        waiting = copy.deepcopy(item["results"]["nera"])
        waiting["service"]["close_wait"] = 1
        self.assertEqual(list(fuzz.failed_rules(waiting, item)), ["sockets_baseline"])

    def test_a_client_that_stalls_while_the_service_is_up_fails_no_stall(self):
        item = results("wire", 4)
        stalled = copy.deepcopy(item["results"]["beam"])
        stalled["clients"][0].update(ending="stall", received=10)
        self.assertEqual(list(fuzz.failed_rules(stalled, item)), ["no_stall"])

    def test_service_down_is_expected_only_when_descriptors_were_starved(self):
        item = results("wire", 4)
        down = copy.deepcopy(item["results"]["nera"])
        down["service"].update(up=False, exit="accept_failed", sockets_after=None)
        self.assertEqual(list(fuzz.failed_rules(down, item)), ["service_up"])
        self.assertEqual(fuzz.failed_rules(down, {**item, "nofile": 64}), {})

    # Intent: the captain asked that a seed where the service exits with accept emfile be not
    # comparable (seeds 7375 and 7544 on a5a3edf in the 64-descriptor storm).
    def test_a_service_that_exits_with_emfile_makes_the_seed_not_comparable(self):
        item = results("wire", 4)
        self.assertFalse(fuzz.service_starved(item["results"]))
        for engine in fuzz.ENGINES:
            starved = copy.deepcopy(item["results"])
            starved[engine]["service"].update(up=False, exit="emfile", sockets_after=None)
            self.assertTrue(fuzz.service_starved(starved), engine)
            other = copy.deepcopy(item["results"])
            other[engine]["service"].update(up=False, exit="accept_failed", sockets_after=None)
            self.assertFalse(fuzz.service_starved(other), engine)

    def test_driver_failures_map_to_the_rule_they_break(self):
        self.assertEqual(fuzz.rule_for_failure("socket FDs: 3 -> 4"), "sockets_baseline")
        self.assertEqual(fuzz.rule_for_failure("missing driver marker: server_down"), "no_stall")
        self.assertEqual(fuzz.rule_for_failure("wrong echo for 16 bytes"), "exact_prefix")
        self.assertEqual(fuzz.rule_for_failure("rebind took 190.0 ms"), "service_up")


class UrgentBytes(unittest.TestCase):
    # Intent: NERA-692 harness fix, allow for Linux turning an earlier urgent byte into a normal one.
    def test_a_second_urgent_send_lets_the_first_come_back_inline(self):
        # The shrunk repro: 2,047 bytes, two urgent bytes, 1 byte; both engines echoed the first urgent byte inline.
        sent = fuzz.stream_bytes(0, 2048)
        echoed = sent[:2047] + b"U" + sent[2047:]
        self.assertEqual(fuzz.match_stream(echoed, sent, 2), (True, 2048))

    def test_a_lone_urgent_byte_never_comes_back_inline(self):
        sent = fuzz.stream_bytes(0, 2048)
        echoed = sent[:2047] + b"U" + sent[2047:]
        self.assertEqual(fuzz.match_stream(echoed, sent, 1), (False, 2047))

    def test_only_urgent_bytes_are_allowed_extra_and_one_fewer_than_the_urgent_sends(self):
        sent = fuzz.stream_bytes(0, 64)
        self.assertEqual(fuzz.match_stream(sent[:10] + b"X" + sent[10:], sent, 5), (False, 10))
        self.assertEqual(fuzz.match_stream(sent[:10] + b"UU" + sent[10:], sent, 2), (False, 11))
        self.assertEqual(fuzz.match_stream(sent[:10] + b"UU" + sent[10:], sent, 3), (True, 64))

    def test_an_inline_urgent_byte_next_to_the_same_byte_in_the_stream_is_still_allowed(self):
        self.assertEqual(fuzz.match_stream(b"abUUcd", b"abUcd", 2), (True, 5))
        self.assertEqual(fuzz.match_stream(b"abUUUcd", b"abUcd", 2), (False, 4))

    def test_a_half_closed_client_with_an_inline_urgent_byte_got_everything(self):
        item = copy.deepcopy(results("wire", 4))
        nera = item["results"]["nera"]
        client = next(c for c in nera["clients"] if c["half_closed"])
        client.update(received=client["expected"] + 1, stream_received=client["expected"], urgent_sent=2)
        self.assertEqual(fuzz.failed_rules(nera, item), {})
        client["stream_received"] -= 1
        self.assertEqual(list(fuzz.failed_rules(nera, item)), ["half_close_complete"])


class LostResets(unittest.TestCase):
    # Intent: NERA-692 harness fix, exempt sockets a zero-linger reset lost to netem leaves open.
    def lossy(self, item, held, slack):
        nera = copy.deepcopy(item["results"]["nera"])
        nera["service"].update(sockets_after=nera["service"]["sockets_before"] + held, reset_slack=slack)
        return nera

    def test_each_lost_reset_may_leave_one_socket(self):
        item = results("wire", 4)
        self.assertEqual(fuzz.failed_rules(self.lossy(item, 2, 2), item), {})
        self.assertEqual(list(fuzz.failed_rules(self.lossy(item, 3, 2), item)), ["sockets_baseline"])
        self.assertEqual(list(fuzz.failed_rules(self.lossy(item, 1, 0), item)), ["sockets_baseline"])

    def test_held_sockets_within_the_slack_are_not_an_outcome(self):
        item = results("wire", 4)
        self.assertIn(("sockets", "baseline"), fuzz.normalize(self.lossy(item, 1, 1)))
        self.assertIn(("sockets", "leak"), fuzz.normalize(self.lossy(item, 1, 0)))


def recovery_miss(name):
    """A real reading the harness took at a netem rule miss on a GitHub-hosted runner."""
    return copy.deepcopy(json.loads((FIXTURES / "netem-recovery-misses.json").read_text())[name])


class Readings:
    """Stands in for service_connections: returns `before` until `switch_at` seconds have passed, then `after`."""

    def __init__(self, before, after=None, switch_at=None):
        self.before, self.after, self.switch_at = before, after, switch_at
        self.started = time.monotonic()

    def __call__(self, pid):
        late = self.switch_at is not None and time.monotonic() - self.started >= self.switch_at
        return self.after if late else self.before


class DroppedFins(unittest.TestCase):
    # Intent: NERA-711, wire sockets_baseline misses on netem-loss seeds. On a GitHub-hosted runner 42 of 43 had a
    # client end still FIN_WAIT1 at the 1 s check, its FIN dropped by netem and not yet resent; all 43 cleared
    # within 2.1 s.
    def setUp(self):
        self.reading = recovery_miss("wire_dropped_fin")["service"]["miss"]["tcp"]
        landed = copy.deepcopy(self.reading)
        connection = landed["connections"][0]
        connection.update(state="CLOSE_WAIT", client={**connection["client"], "state": "FIN_WAIT2", "unacked": 0,
                                                      "timer": None, "timer_ms": 0})
        self.landed = landed
        original = fuzz.service_connections
        self.addCleanup(setattr, fuzz, "service_connections", original)

    def test_a_client_fin_still_being_resent_is_in_flight_and_one_that_landed_is_not(self):
        self.assertEqual(fuzz.closes_in_flight(self.reading["connections"]), 1)
        self.assertEqual(fuzz.closes_in_flight(self.landed["connections"]), 0)

    def test_the_socket_check_waits_until_the_resent_fin_lands(self):
        fuzz.service_connections = Readings(self.reading, self.landed, switch_at=0.3)
        started = time.monotonic()
        fuzz.await_closes(pid=1, seconds=5)
        self.assertGreaterEqual(time.monotonic() - started, 0.3)
        self.assertLess(time.monotonic() - started, 1.0)

    def test_a_fin_that_never_lands_stops_the_wait_at_its_bound(self):
        fuzz.service_connections = Readings(self.reading)
        started = time.monotonic()
        fuzz.await_closes(pid=1, seconds=0.2)
        self.assertLess(time.monotonic() - started, 0.6)


class ExitedService(unittest.TestCase):
    # Intent: NERA-711 validation on a GitHub-hosted runner. On wire seeds 7375 and 7544 the service exits with accept
    # emfile, and the wait for resent FINs then read its descriptors as a zombie and became a harness error on both
    # engines, every pass: PermissionError: [Errno 13] Permission denied: '/proc/139506/fd'.
    def setUp(self):
        for name, value in (("socket_inodes", self.refused), ("tcp_rows", lambda: [])):
            self.addCleanup(setattr, fuzz, name, getattr(fuzz, name))
            setattr(fuzz, name, value)

    @staticmethod
    def refused(pid):
        raise PermissionError(13, "Permission denied", f"/proc/{pid}/fd")

    def test_an_exited_service_holds_no_connections(self):
        self.assertEqual(fuzz.service_connections(139506), {"held": 0, "held_unlisted": 0, "connections": [], "unserved_clients": []})

    def test_the_wait_for_resent_fins_ends_when_the_service_has_exited(self):
        started = time.monotonic()
        fuzz.await_closes(139506, seconds=5)
        self.assertLess(time.monotonic() - started, 1.0)


class LifecycleRecovery(unittest.TestCase):
    # Intent: NERA-711, lifecycle sockets_baseline and no_stall misses on netem-loss seeds. On a GitHub-hosted runner
    # all 76 socket misses followed a reset netem dropped (service end still ESTABLISHED, client end gone, never
    # settled); all 40 worker markers came after Gate 1's 3 s wait, 34 with the service end in SYN_RECV after a
    # dropped handshake ACK; and 6 connects or reads timed out at Gate 1's 3 s limit.
    def setUp(self):
        self.listener = socket.create_server(("127.0.0.1", 0))
        self.listener.settimeout(5)
        self.addCleanup(self.listener.close)
        self.patch(fuzz, "ADDRESS", self.listener.getsockname())
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.work = Path(directory.name)
        self.process = type("Process", (), {"pid": 1, "poll": lambda self: None})()

    def patch(self, module, name, value):
        self.addCleanup(setattr, module, name, getattr(module, name))
        setattr(module, name, value)

    def gate_1_timeout(self, seconds):
        for module in (fuzz, lifecycle):
            self.patch(module, "TIMEOUT", seconds)

    def client(self):
        sock = socket.socket()
        self.addCleanup(sock.close)
        sock.bind(("127.0.0.1", 0))
        return sock, sock.getsockname()[1]

    def reset_run(self, lossy, keep_client_row):
        """A run whose last client resets while the service still holds the socket count of the lost-reset reading."""
        miss = recovery_miss("lifecycle_lost_reset")
        expected, held = map(int, re.fullmatch(r"socket FDs: (\d+) -> (\d+)", miss["failure"]).groups())
        sock, port = self.client()
        sock.connect(fuzz.ADDRESS)
        rows = miss["miss"]["tcp"]["connections"]
        service_end = next(row for row in rows if row["state"] == "ESTABLISHED")
        rows = [row for row in rows if row is not service_end]
        if keep_client_row:
            rows.append(dict(service_end, remote=port))
        self.patch(fuzz, "service_connections", Readings({"connections": rows}))
        driver = fuzz.BootDriver(self.process, None, self.work, lossy=lossy)
        driver.fds = lambda: held
        run = fuzz.LifecycleRun(driver, {"ops": []})
        run.up_base = expected
        run.clients = {0: sock}
        return run, {"id": miss["miss"]["op"]["id"], "op": "reset", "client": 0}, miss["failure"], held

    def test_a_reset_netem_dropped_is_counted_until_the_service_ends(self):
        run, op, _failure, held = self.reset_run(lossy=True, keep_client_row=True)
        run.reset(op)
        self.assertEqual(run.trace, [{"id": op["id"], "op": "reset", "outcome": "closed", "reset_lost": True}])
        self.assertEqual(run.expected_sockets(), held)

    def test_without_netem_loss_a_socket_held_after_a_reset_is_a_miss(self):
        run, op, failure, _held = self.reset_run(lossy=False, keep_client_row=True)
        with self.assertRaisesRegex(AssertionError, f"^{failure}$"):
            run.reset(op)

    def test_a_socket_held_after_a_reset_that_arrived_is_a_miss_under_loss(self):
        run, op, failure, _held = self.reset_run(lossy=True, keep_client_row=False)
        with self.assertRaisesRegex(AssertionError, f"^{failure}$"):
            run.reset(op)

    def accept(self, handshake_seconds, marker_seconds):
        """BootDriver.accept under loss while the service end stays SYN_RECV for `handshake_seconds` and the worker
        marker is logged after `marker_seconds`; returns the seconds accept took, or its failure."""
        miss = recovery_miss("lifecycle_lost_handshake_ack")["miss"]["tcp"]
        pending = next(row for row in miss["connections"] if row["state"] == "SYN_RECV")
        admitted = next(row for row in miss["connections"] if row["state"] == "ESTABLISHED")
        sock, port = self.client()
        self.patch(fuzz, "service_connections", Readings(
            {"connections": [dict(pending, remote=port)]},
            {"connections": [dict(admitted, remote=port)]} if handshake_seconds is not None else None,
            switch_at=handshake_seconds))
        path = self.work / "log"
        path.write_bytes(b"")

        def admit():
            with path.open("ab") as stream:
                stream.write(b"worker\n")

        writer = threading.Timer(marker_seconds, admit)
        writer.start()
        self.addCleanup(writer.cancel)
        with path.open("rb") as log:
            started = time.monotonic()
            try:
                fuzz.BootDriver(self.process, log, self.work, lossy=True).accept(sock)
            except AssertionError as error:
                return str(error)
            return time.monotonic() - started

    def test_the_worker_marker_wait_starts_once_the_handshake_ack_lands(self):
        self.gate_1_timeout(0.3)
        took = self.accept(handshake_seconds=0.5, marker_seconds=0.6)
        self.assertIsInstance(took, float)
        self.assertGreaterEqual(took, 0.6)

    def test_a_handshake_that_never_completes_is_still_a_marker_miss(self):
        self.gate_1_timeout(0.2)
        self.patch(fuzz, "RECOVERY_SECONDS", 0.3)
        self.assertEqual(self.accept(handshake_seconds=None, marker_seconds=5), "missing driver marker: worker")

    def test_an_echo_resent_after_gate_1s_read_limit_still_reaches_the_client(self):
        self.gate_1_timeout(0.2)
        self.patch(fuzz, "RECOVERY_SECONDS", 2)
        sock, port = self.client()
        admitted = next(row for row in recovery_miss("lifecycle_lost_handshake_ack")["miss"]["tcp"]["connections"]
                        if row["state"] == "ESTABLISHED")
        self.patch(fuzz, "service_connections", Readings({"connections": [dict(admitted, remote=port)]}))
        path = self.work / "log"
        path.write_bytes(b"worker\n")

        def serve():
            server, _ = self.listener.accept()
            with server:
                data = server.recv(64)
                time.sleep(0.5)
                server.sendall(data)

        service = threading.Thread(target=serve)
        service.start()
        self.addCleanup(service.join)
        with path.open("rb") as log:
            driver = fuzz.BootDriver(self.process, log, self.work, lossy=True)
            driver.fds = lambda: 0
            run = fuzz.LifecycleRun(driver, {"ops": []})
            run.connect({"id": 0, "op": "connect", "client": 0})
        run.clients[0].close()
        self.assertEqual(run.trace, [{"id": 0, "op": "connect", "outcome": "echoed"}])


class HarnessErrors(unittest.TestCase):
    # Intent: NERA-692 harness fix, record a harness error as that engine's miss and keep the run.
    def test_a_harness_error_is_that_engines_miss(self):
        reading = {"corpus": "lifecycle", "engine": "beam", "seed": 9,
                   "harness_error": "Traceback\nAssertionError: missing driver marker: lifecycle_ready"}
        self.assertEqual(fuzz.failed_rules(reading, {}),
                         {"harness_error": "AssertionError: missing driver marker: lifecycle_ready"})
        self.assertIn("harness_error", fuzz.RULES)

    def test_a_failed_worker_gives_a_reading_and_the_other_engine_still_runs(self):
        class Good:
            def run(self, scenario, variant):
                return {"corpus": "wire", "engine": "nera", "seed": scenario["seed"]}

        class Failing:
            def run(self, scenario, variant):
                raise fuzz.HarnessError("beam worker exited on seed 9")

        pair = fuzz.Pair.__new__(fuzz.Pair)
        pair.workers = {"beam": Failing(), "nera": Good()}
        readings = pair.run({"corpus": "wire", "seed": 9})
        self.assertEqual(readings["beam"]["harness_error"], "beam worker exited on seed 9")
        self.assertEqual(readings["nera"], {"corpus": "wire", "engine": "nera", "seed": 9})


class Builds(unittest.TestCase):
    # Intent: NERA-692 harness fix, build both engines from a scratch copy with a 1,024 listen backlog.
    def test_the_scratch_copy_listens_with_a_backlog_and_the_pinned_source_does_not(self):
        pinned = fuzz.SOURCE.read_text()
        self.assertNotIn("backlog", pinned)
        scratch = fuzz.with_backlog(pinned)
        listen = scratch[scratch.index("gen_tcp:listen(4000"):]
        self.assertIn("{reuseaddr, true},\n            {backlog, 1024},\n", listen)
        self.assertEqual(scratch.replace("            {backlog, 1024},\n", ""), pinned)

    def test_planted_copies_get_the_backlog_too(self):
        for bug in fuzz.PLANTED_BUGS:
            self.assertIn("{backlog, 1024}", fuzz.with_backlog(fuzz.planted_source(bug)), bug)


# The probe suspends the server so it cannot handle the worker's exit, resets the client, then reports
# whether the accepted socket is still open, and again once the server runs.
CLOSE_PROBE = """
-module(close_probe).
-export([run/0]).

run() ->
    Self = self(),
    {Server, Ref} = spawn_monitor(fun () -> echo_server:start(Self) end),
    receive
        {echo, Server, {started, _, _}} -> ok;
        {'DOWN', Ref, process, Server, Why} -> exit({server_down, Why})
    after 5000 -> exit(no_start)
    end,
    {ok, Client} = gen_tcp:connect({127, 0, 0, 1}, 4000, [binary, {active, false}]),
    Sock = receive {echo, Server, {worker, _, S}} -> S after 5000 -> exit(no_worker) end,
    true = erlang:suspend_process(Server),
    ok = inet:setopts(Client, [{linger, {true, 0}}]),
    ok = gen_tcp:close(Client),
    timer:sleep(200),
    Held = descriptor(Sock),
    true = erlang:resume_process(Server),
    timer:sleep(200),
    io:format("probe ~p ~p~n", [Held, descriptor(Sock)]).

descriptor(Sock) ->
    case inet:sockname(Sock) of
        {ok, _} -> open;
        {error, _} -> closed
    end.
"""


@unittest.skipUnless(shutil.which("erl") and shutil.which("erlc"), "needs Erlang/OTP")
class LifecycleCopy(unittest.TestCase):
    # Intent: lifecycle seeds 867, 936 and 1947 of the Gate 2 fuzz on dfc30fe, where a stop after a reset read
    # peer_reset on BEAM and drained on Nera because BEAM's driver dropped the socket before the server
    # handled the reset worker's exit, and the harness's socket wait let the stop overtake that exit.
    def probe(self, source_text):
        """('open' or 'closed' while the server is suspended after a client reset, the same once it runs)."""
        with tempfile.TemporaryDirectory() as directory:
            folder = Path(directory)
            (folder / fuzz.SOURCE.name).write_text(source_text)
            (folder / "close_probe.erl").write_text(CLOSE_PROBE)
            for module in (fuzz.SOURCE.name, "close_probe.erl"):
                subprocess.run(["erlc", module], cwd=folder, check=True, capture_output=True)
            output = subprocess.run(["erl", "-noshell", "-pa", ".", "-eval", "close_probe:run(), halt()."],
                                    cwd=folder, check=True, capture_output=True, text=True, timeout=30).stdout
        words = [line.split() for line in output.splitlines() if line.startswith("probe ")]
        self.assertEqual(len(words), 1, output)
        return tuple(words[0][1:])

    def test_the_lifecycle_copy_keeps_a_reset_socket_until_the_server_handles_the_exit(self):
        lifecycle = fuzz.lifecycle_source(fuzz.with_backlog(fuzz.SOURCE.read_text()))
        self.assertEqual(self.probe(lifecycle), ("open", "closed"))

    def test_beams_default_drops_a_reset_socket_before_the_server_handles_the_exit(self):
        self.assertEqual(self.probe(fuzz.with_backlog(fuzz.SOURCE.read_text())), ("closed", "closed"))


class Boot(unittest.TestCase):
    # Intent: NERA-692 harness fix, give boots their own deadline instead of Gate 1's 3 s marker wait.
    def boot(self, delay):
        process = type("Process", (), {"poll": lambda self: None})()
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory) / "log"
            path.write_bytes(b"booting\n")
            def announce():
                with path.open("ab") as stream:
                    stream.write(b"lifecycle_ready\n")

            writer = threading.Timer(delay, announce)
            writer.start()
            try:
                with path.open("rb") as log:
                    started = time.monotonic()
                    try:
                        return fuzz.BootDriver(process, log, Path(directory)).line("lifecycle_ready"), None
                    except AssertionError as error:
                        return None, (str(error), time.monotonic() - started)
            finally:
                writer.join()

    def test_the_boot_marker_is_waited_for_until_the_boot_deadline(self):
        original = fuzz.BOOT_SECONDS
        try:
            fuzz.BOOT_SECONDS = 1.0
            self.assertEqual(self.boot(0.3), ([], None))
            fuzz.BOOT_SECONDS = 0.2
            result, failure = self.boot(0.6)
        finally:
            fuzz.BOOT_SECONDS = original
        self.assertIsNone(result)
        self.assertEqual(failure[0], "missing driver marker: lifecycle_ready")
        self.assertLess(failure[1], 0.55)


class NetemStalls(unittest.TestCase):
    # Intent: NERA-715, no_stall misses on netem-loss seeds were TCP waiting on a resend timer that an earlier slow
    # handshake had stretched. The wire rule waits as long as lifecycle reads under loss, namespaces keep no
    # round-trip cache, and each miss records what the kernel held.
    def test_a_stall_waits_for_tcp_recovery_only_under_netem_loss(self):
        lossy = {"netem": {"loss": 1, "delay_ms": 10, "jitter_ms": 0, "reorder": False}}
        delay_only = {"netem": {"loss": 0, "delay_ms": 10, "jitter_ms": 0, "reorder": False}}
        self.assertEqual(fuzz.stall_limit(lossy), fuzz.RECOVERY_SECONDS)
        self.assertEqual(fuzz.stall_limit(delay_only), fuzz.STALL_SECONDS)
        self.assertEqual(fuzz.stall_limit({"netem": None}), fuzz.STALL_SECONDS)
        self.assertEqual((fuzz.STALL_SECONDS, fuzz.RECOVERY_SECONDS), (5, 10))

    def test_the_engine_namespace_and_each_soak_lane_turn_the_metrics_cache_off_before_the_engine_starts(self):
        args = type("Args", (), {"engine": "nera", "out": Path("out"), "hours": 1, "hour_seconds": 3600, "seed": 1,
                                 "schedulers": 4})()
        for command in (fuzz.namespace_command(["engine"]), soak.lane_command(args, "service", Path("w"), Path("v"))):
            self.assertEqual(command[:3], ["unshare", "-Urn", "sh"])
            setup = command[command.index("-ec") + 1]
            self.assertLess(setup.index("echo 1 > /proc/sys/net/ipv4/tcp_no_metrics_save"), setup.index("exec"))
            self.assertLess(setup.index("tcp_no_metrics_save"), setup.index("ip link set lo up"))

    def test_the_loss_multiplier_scales_the_netem_loss_a_scenario_draws(self):
        config = {"loss": 2.5, "delay_ms": 0, "jitter_ms": 0, "reorder": False}
        commands = []
        with mock.patch.object(fuzz.subprocess, "run", lambda command, **_: commands.append(command)):
            with mock.patch.dict(fuzz.os.environ, {fuzz.LOSS_SCALE_ENV: "3"}):
                with fuzz.netem(config):
                    pass
            with mock.patch.dict(fuzz.os.environ):
                fuzz.os.environ.pop(fuzz.LOSS_SCALE_ENV, None)
                with fuzz.netem(config):
                    pass
        self.assertEqual(commands[0][-2:], ["loss", "7.5%"])
        self.assertEqual(commands[2][-2:], ["loss", "2.5%"])

    def test_ss_readings_of_a_stalled_connection_give_both_ends_timer_rto_backoff_and_rtt(self):
        # Real `ss -tinoemH` output of a BEAM wire seed 1368 stall at 3x loss on a WSL2 runner, with the cgroup removed.
        service, client = fuzz.ss_ends((FIXTURES / "stalled-connection.ss").read_text())
        self.assertEqual((service["state"], service["send_q"], service["recv_q"]), ("ESTAB", 29, 0))
        self.assertEqual((service["timer"], service["rto"], service["backoff"], service["rtt"]),
                         ("on,1.572sec,1", 4080, 1, 7.164))
        self.assertEqual((service["local"], service["peer"]), ("127.0.0.1:4000", "127.0.0.1:39164"))
        self.assertEqual((client["state"], client["send_q"], client["timer"], client["rto"], client["backoff"]),
                         ("ESTAB", 0, None, 212, None))

    @unittest.skipUnless(sys.platform == "linux" and shutil.which("ss"), "reads /proc/net/tcp and ss")
    def test_a_reading_of_a_live_connection_has_both_ends_from_proc_and_ss(self):
        with socket.socket() as listener:
            listener.bind(("127.0.0.1", 0))
            listener.listen()
            with socket.create_connection(listener.getsockname()) as client:
                served, _ = listener.accept()
                with served:
                    reading = fuzz.stall_reading(client.getsockname()[1])
        self.assertEqual(len(reading["rows"]), 2)
        self.assertEqual(len(reading["ss"]), 2)
        self.assertEqual({end["state"] for end in reading["ss"]}, {"ESTAB"})

    def run_client(self, echo_after, stall_seconds, watch_seconds=3):
        """One client sends 5 bytes to a server that echoes them after `echo_after` s (or never, if None)."""
        spec = {"id": 1, "start_ms": 0, "slow": False,
                "steps": [{"op": "send", "n": 5, "nodelay": True, "frag": "whole", "gap_ms": 0},
                          {"op": "echo"}]}
        server = socket.socket()
        server.bind(("127.0.0.1", 0))
        server.listen()

        def serve():
            connection, _ = server.accept()
            with connection:
                data = connection.recv(5)
                if echo_after is not None:
                    time.sleep(echo_after)
                    connection.sendall(data)
                time.sleep(watch_seconds + 3)

        thread = threading.Thread(target=serve, daemon=True)
        thread.start()
        client = fuzz.Client(spec, stall_seconds)
        with mock.patch.object(fuzz, "ADDRESS", server.getsockname()), \
                mock.patch.object(fuzz, "STALL_WATCH_SECONDS", watch_seconds):
            client.run()
        server.close()
        return client.result()

    def test_an_echo_that_comes_within_the_wait_is_not_a_stall(self):
        result = self.run_client(echo_after=1.2, stall_seconds=3)
        self.assertEqual(result["ending"], "closed")
        self.assertNotIn("stall", result)

    def test_an_echo_that_comes_after_the_wait_is_a_stall_that_records_when_it_cleared(self):
        result = self.run_client(echo_after=1.5, stall_seconds=1)
        self.assertEqual(result["ending"], "stall")
        self.assertEqual(result["received"], 0)
        late = result["stall"]["late"]
        self.assertEqual(late["late_bytes"], 5)
        self.assertGreater(late["complete_ms"], 200)
        self.assertLess(late["complete_ms"], 1500)
        self.assertGreaterEqual(result["stall"]["quiet_s"], 1)
        self.assertIn("rows", result["stall"]["tcp"])

    def test_bytes_that_never_come_are_a_stall_with_no_completion(self):
        result = self.run_client(echo_after=None, stall_seconds=1, watch_seconds=1)
        self.assertEqual(result["ending"], "stall")
        late = result["stall"]["late"]
        self.assertEqual((late["late_bytes"], late["complete_ms"], late["eof_ms"]), (0, None, None))


class Corpus(unittest.TestCase):
    # Intent: the corpus bounds in the plan card.
    def test_the_same_seed_gives_the_same_scenario(self):
        for corpus, generate in fuzz.GENERATORS.items():
            self.assertEqual(generate(41), generate(41), corpus)
            self.assertNotEqual(generate(41), generate(42), corpus)

    def test_wire_scenarios_stay_inside_the_card_bounds(self):
        for seed in range(300):
            scenario = fuzz.generate_wire(seed)
            self.assertTrue(1 <= len(scenario["clients"]) <= 16)
            for client in scenario["clients"]:
                self.assertTrue(1 <= len(client["steps"]) <= 40)
                for step in client["steps"]:
                    if step["op"] == "send":
                        self.assertIn(step["n"], fuzz.PAYLOADS)
                        self.assertIn(step["gap_ms"], (0, 1, 10, 50))
                    if step["op"] == "idle":
                        self.assertLessEqual(step["ms"], 1000)
            for storm in scenario["storms"]:
                self.assertTrue(50 <= storm["n"] <= 500)
            if scenario["netem"]:
                self.assertTrue(0 <= scenario["netem"]["loss"] <= 2)
                self.assertTrue(0 <= scenario["netem"]["delay_ms"] <= 20)
            self.assertIn(scenario["nofile"], (None, 64))

    def test_netem_and_low_descriptor_limit_hit_about_their_shares(self):
        scenarios = [fuzz.generate_wire(seed) for seed in range(2000)]
        netem = sum(bool(s["netem"]) for s in scenarios) / len(scenarios)
        nofile = sum(bool(s["nofile"]) for s in scenarios) / len(scenarios)
        self.assertAlmostEqual(netem, 0.20, delta=0.03)
        self.assertAlmostEqual(nofile, 0.05, delta=0.02)

    def test_payload_bytes_name_their_client_and_carry_nul_ff_and_crlf(self):
        data = fuzz.stream_bytes(9, 8448)
        self.assertEqual(len(data), 8448)
        self.assertEqual(data[:4], bytes([9, 0, 0, 0]))
        for pattern in (b"\x00\xff", b"\r\n"):
            self.assertIn(pattern, data[4:])
        self.assertEqual(fuzz.stream_bytes(9, 3), bytes([9, 0, 0]))

    def test_every_planted_bug_edits_the_service_source_exactly_once(self):
        original = fuzz.SOURCE.read_text()
        for bug in fuzz.PLANTED_BUGS:
            self.assertNotEqual(fuzz.planted_source(bug), original, bug)
        self.assertEqual(set(fuzz.PLANTED_RULES), set(fuzz.PLANTED_BUGS))


class SoakPlan(unittest.TestCase):
    # Intent: the soak schedule on the card, in real time and compressed.
    def args(self, hours=24, hour_seconds=3600):
        return type("Args", (), {"hours": hours, "hour_seconds": hour_seconds})()

    def test_day_has_96_bursts_24_netem_windows_and_48_quiet_checks(self):
        plan = soak.lane_plan(self.args())
        kinds = [kind for _, kind in plan]
        self.assertEqual((kinds.count("burst"), kinds.count("netem"), kinds.count("quiet")), (96, 24, 48))
        bursts = [t for t, kind in plan if kind == "burst"]
        self.assertEqual({round(b - a) for a, b in zip(bursts, bursts[1:])}, {900})
        quiet = [t for t, kind in plan if kind == "quiet"]
        self.assertEqual({round(b - a) for a, b in zip(quiet, quiet[1:])}, {1800})

    def test_netem_windows_never_overlap_a_quiet_check(self):
        for hour_seconds in (3600,):
            scale = hour_seconds / 3600
            plan = soak.lane_plan(self.args(hours=12, hour_seconds=hour_seconds))
            windows = [(t, t + 300 * scale) for t, kind in plan if kind == "netem"]
            longest_check = soak.QUIET_WAIT_SECONDS + 1 + 1
            for t, kind in plan:
                if kind == "quiet":
                    for start, end in windows:
                        self.assertFalse(start < t + longest_check and t < end, (hour_seconds, t, start))


class MemoryRule(unittest.TestCase):
    # Intent: the card's memory rule, on real 10-second samples of the service process from the rehearsal.
    HOURS, HOUR_SECONDS = 12, 150

    def judge(self, data):
        return soak.memory_rule(data, self.HOURS, self.HOUR_SECONDS)

    def test_real_steady_service_memory_passes_on_both_engines(self):
        for engine in fuzz.ENGINES:
            passed, detail = self.judge(samples(engine))
            self.assertTrue(passed, f"{engine}: {detail}")

    def test_a_leak_added_to_real_samples_fails_by_its_added_slope(self):
        data = samples("nera")
        clean = soak.memory_stats(data, self.HOURS, self.HOUR_SECONDS)["slope"]
        leaking = copy.deepcopy(data)
        for sample in leaking:
            sample["rss_kb"] += int(3 * 1024 * sample["t"] / self.HOUR_SECONDS)
        stats = soak.memory_stats(leaking, self.HOURS, self.HOUR_SECONDS)
        self.assertAlmostEqual(stats["slope"] - clean, 3.0, delta=0.02)
        self.assertFalse(self.judge(leaking)[0])

    def test_a_slow_leak_fails_the_trend_alone_while_the_peak_ratio_still_holds(self):
        leaking = copy.deepcopy(samples("nera"))
        for sample in leaking:
            sample["rss_kb"] += int(0.2 * 1024 * sample["t"] / self.HOUR_SECONDS)
        stats = soak.memory_stats(leaking, self.HOURS, self.HOUR_SECONDS)
        self.assertGreater(stats["slope"], soak.MEMORY_TREND_MIB_PER_HOUR)
        self.assertLessEqual(stats["ratio"], soak.MEMORY_LAST_PEAK_RATIO)
        self.assertFalse(self.judge(leaking)[0])

    def test_a_late_spike_fails_the_last_four_hours_peak_even_without_a_trend(self):
        data = copy.deepcopy(samples("beam"))
        early_peak = max(s["rss_kb"] for s in data if 2 <= s["t"] / self.HOUR_SECONDS <= 6)
        for sample in data:
            if sample["t"] / self.HOUR_SECONDS >= 11.5:
                sample["rss_kb"] = int(early_peak * 1.2)
        stats = soak.memory_stats(data, self.HOURS, self.HOUR_SECONDS)
        self.assertGreater(stats["ratio"], 1.10)
        self.assertFalse(self.judge(data)[0])

    def test_missing_samples_are_not_a_pass(self):
        data = samples("nera")
        self.assertFalse(self.judge(data[: len(data) // 2])[0])
        self.assertFalse(self.judge([])[0])

    def test_under_ten_hours_cannot_pass(self):
        self.assertFalse(soak.memory_rule(samples("nera"), 6, self.HOUR_SECONDS)[0])

    def test_linear_slope_of_a_line_is_its_gradient(self):
        self.assertAlmostEqual(soak.linear_slope([(0, 5.0), (1, 7.0), (2, 9.0)]), 2.0)
        self.assertIsNone(soak.linear_slope([(1, 1.0)]))


class Validity(unittest.TestCase):
    # Intent: a clock jump or a pause voids a soak.
    def test_real_samples_are_valid_and_a_jump_or_gap_is_not(self):
        data = samples("beam")
        self.assertEqual(soak.validity(data), [])
        jumped = copy.deepcopy(data)
        for sample in jumped[20:]:
            sample["wall"] += 60
        self.assertEqual(len(soak.validity(jumped)), 1)
        paused = copy.deepcopy(data)
        for sample in paused[20:]:
            sample["mono"] += 120
            sample["wall"] += 120
        self.assertIn("sampling gap", soak.validity(paused)[0])


if __name__ == "__main__":
    unittest.main()

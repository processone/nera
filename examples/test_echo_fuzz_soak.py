"""Tests for the pure parts of check_echo_fuzz.py and check_echo_soak.py.

The fixtures are real data from the A8 WSL2 rehearsal (BEAM and Nera on OTP 27.3.4.6, Nera built from the
pinned runtime): client and service readings of wire and lifecycle seeds, and 10-second samples of
the service process from a 12-compressed-hour soak. Run with
`python3 -m unittest discover -s examples -p 'test_echo_*.py'`.
"""

import copy
import json
from pathlib import Path
import unittest

import check_echo_fuzz as fuzz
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

    def test_divergence_is_an_outcome_only_one_engine_showed(self):
        seen = {"beam": {("client", 1, "eof", "full"), ("sockets", "leak")},
                "nera": {("client", 1, "eof", "full"), ("sockets", "baseline"), ("sockets", "leak")}}
        self.assertEqual(fuzz.divergent_atoms(seen), {"beam_only": [], "nera_only": [("sockets", "baseline")]})

    def test_one_race_on_many_seeds_has_one_shape(self):
        self.assertEqual(fuzz.atom_shape(("op", 3, "stop", "normal:peer_reset", False, "")),
                         fuzz.atom_shape(("op", 17, "stop", "normal:peer_reset", False, "")))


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

    def test_driver_failures_map_to_the_rule_they_break(self):
        self.assertEqual(fuzz.rule_for_failure("socket FDs: 3 -> 4"), "sockets_baseline")
        self.assertEqual(fuzz.rule_for_failure("missing driver marker: server_down"), "no_stall")
        self.assertEqual(fuzz.rule_for_failure("wrong echo for 16 bytes"), "exact_prefix")
        self.assertEqual(fuzz.rule_for_failure("rebind took 190.0 ms"), "service_up")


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

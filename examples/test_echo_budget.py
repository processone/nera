"""Gate 3 budget checks against recorded echo-service rehearsal readings."""

import json
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest

import check_echo_perf as perf

FIXTURE = Path(__file__).with_name("echo_perf_fixtures") / "macos-nera-run.json"
SCRIPT = Path(__file__).with_name("check_echo_perf.py")


class ServiceFitBudgets(unittest.TestCase):
    # Intent: the approved Gate 3 service-fit set checks medians and refuses missing evidence.
    def test_rehearsal_readings_report_passes_and_fail_closed_for_missing_metrics(self):
        run = json.loads(FIXTURE.read_text())
        windows = perf.load_windows(run["load"], run["samples"], run["seconds"])
        measurements = perf.flatten(windows)
        beam = dict(measurements)
        beam["ordinary.connection_p99_ms"] *= 2
        beam["burst.p99_ms"] /= 2
        del beam["settle.rss_steady_mib"]
        summary = {"valid_runs": {"nera": 5, "beam": 5}, "void": [],
                   "medians": {"nera": measurements, "beam": beam}}
        with tempfile.TemporaryDirectory() as directory:
            out = Path(directory)
            (out / "summary.json").write_text(json.dumps(summary))
            (out / "meta.json").write_text(json.dumps({"qualifying": True, "load": {"ordinary_rate": 2000}}))
            result = subprocess.run([sys.executable, str(SCRIPT), "check", "--out", directory],
                                    text=True, capture_output=True)
        self.assertEqual(result.returncode, 1, result.stderr)
        self.assertIn("PASS qualifying run: True", result.stdout)
        self.assertIn("PASS valid runs:", result.stdout)
        self.assertIn("PASS no void runs:", result.stdout)
        self.assertIn("FAIL ordinary.echoes_per_s: Nera=10.0, = 2000", result.stdout)
        self.assertIn("FAIL ordinary.p99_ms: Nera=4.3, <= 1", result.stdout)
        self.assertIn("PASS settle.p99_ms: Nera=0.768, <= 1", result.stdout)
        self.assertIn("FAIL throughput.echoes_per_s: Nera=None, >= 50000", result.stdout)
        self.assertIn("PASS ordinary.connection_p99_ms:", result.stdout)
        self.assertIn("FAIL burst.p99_ms:", result.stdout)
        self.assertIn("FAIL settle.rss_steady_mib:", result.stdout)

    def test_rehearsal_is_not_a_qualifying_run(self):
        with tempfile.TemporaryDirectory() as directory:
            out = Path(directory)
            (out / "summary.json").write_text(json.dumps({"valid_runs": {"nera": 5, "beam": 5}, "void": []}))
            (out / "meta.json").write_text(json.dumps({"qualifying": False, "load": {"ordinary_rate": 2000}}))
            result = subprocess.run([sys.executable, str(SCRIPT), "check", "--out", directory],
                                    text=True, capture_output=True)
        self.assertEqual(result.returncode, 1)
        self.assertIn("FAIL qualifying run: False", result.stdout)

    def test_missing_input_fails_without_a_traceback(self):
        with tempfile.TemporaryDirectory() as directory:
            result = subprocess.run([sys.executable, str(SCRIPT), "check", "--out", directory],
                                    text=True, capture_output=True)
        self.assertEqual(result.returncode, 1)
        self.assertIn("FAIL input:", result.stdout)
        self.assertNotIn("Traceback", result.stderr)


if __name__ == "__main__":
    unittest.main()

"""The Cowlib property run's evidence counts only verdicts its drivers printed."""
import unittest
from native_properties import DONE, with_test_defined
from original_sources import PROBE_DONE, verdicts

# Tail of the native run on Cowlib 2.22.0: PropEr's type server crashed in
# cow_iolists:prop_split_test, which stopped the run before its verdict.
NATIVE_TAIL = '''Testing cow_http_hd:prop_parse_upgrade/0
....................................................................................................
OK: Passed 100 test(s).
RESULT:cow_http_hd:prop_parse_upgrade:true
Testing cow_iolists:prop_split_test/0

Error in process <0.323.0>: error:undef
Stacktrace (most recent call first):
  proper_typeserver:parse_type/1 (proper_typeserver.erl, line 615)
'''

# Tail of the BEAM run on the same sources.
BEAM_TAIL = '''Testing cow_http_hd:prop_parse_upgrade/0
....................................................................................................
OK: Passed 100 test(s).
RESULT:cow_http_hd:prop_parse_upgrade:true
Testing cow_iolists:prop_split_test/0
....................................................................................................
OK: Passed 100 test(s).
RESULT:cow_iolists:prop_split_test:true
COWLIB_PROPERTIES_DONE
'''

PROBE = '''RESULT:proper_fun_probe:prop_function0_returns_atom:true
RESULT:proper_fun_probe:prop_function21_past_limit:{error,arity_limit}
PROBE_DONE
'''


class VerdictTests(unittest.TestCase):
    def test_a_crash_leaves_the_running_property_stopped(self):
        self.assertEqual(verdicts(NATIVE_TAIL, DONE),
                         ({'cow_http_hd:prop_parse_upgrade': 'true',
                           'cow_iolists:prop_split_test': 'stopped'}, False))

    def test_a_finished_run_reads_every_printed_verdict(self):
        self.assertEqual(verdicts(BEAM_TAIL, DONE),
                         ({'cow_http_hd:prop_parse_upgrade': 'true',
                           'cow_iolists:prop_split_test': 'true'}, True))
        self.assertEqual(verdicts(PROBE, PROBE_DONE),
                         ({'proper_fun_probe:prop_function0_returns_atom': 'true',
                           'proper_fun_probe:prop_function21_past_limit': '{error,arity_limit}'}, True))

    def test_a_repeated_verdict_is_refused(self):
        repeated = 'RESULT:cow_date:prop_parse_date:true\n'*2+DONE+'\n'
        with self.assertRaises(ValueError):
            verdicts(repeated, DONE)


class TestDefineTests(unittest.TestCase):
    def test_test_is_defined_right_after_the_module_attribute(self):
        source = '%% Copyright (c) Loic Hoguin\n\n-module(cow_date).\n\n-export([parse_date/1]).\n'
        self.assertEqual(with_test_defined(source, 'cow_date'),
                         '%% Copyright (c) Loic Hoguin\n\n-module(cow_date).\n-define(TEST, 1).\n'
                         '\n-export([parse_date/1]).\n')

    def test_a_module_without_its_attribute_is_refused(self):
        with self.assertRaises(RuntimeError):
            with_test_defined('-module(cow_qs).\n', 'cow_date')

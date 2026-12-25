#!/usr/bin/env python3
"""Check how the OTP coverage report reads nera check output and plans calls.

Intent: the OTP coverage report must count each unresolved OTP call once and
tell a library stopped by a language form from one that only misses OTP calls
(the captain's ask for a reproducible OTP coverage report; the roadmap's OTP
coverage track). The fixtures are lines copied from nera check runs at bfc65401.
"""
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import otp_coverage  # noqa: E402

CHECK_OUTPUT = """\
error: unresolved function `ELDAPv3:decode/2`
  ┌─ nera_probe.erl:2:3574
  = hint: exported functions must be defined in the module
error: function `application:ensure_started/1` is not defined
error: function `lists:zipwith3/5` is not exported
error: compiler-specific record_info/2 is not supported
nera: error: 4 errors emitted
"""

LANGUAGE_FORM_OUTPUT = """\
error: compiler-specific record_info/2 is not supported
"""


def test_parse_missing_reads_each_unresolved_call_once():
    missing, other = otp_coverage.parse_missing(CHECK_OUTPUT)
    assert missing == {
        "ELDAPv3:decode/2",
        "application:ensure_started/1",
        "lists:zipwith3/5",
    }, missing
    assert other == ["error: compiler-specific record_info/2 is not supported"], other


def test_classify_library_separates_language_forms_from_missing_calls():
    assert otp_coverage.classify_library(0, "") == ("clean", "")
    assert otp_coverage.classify_library(1, LANGUAGE_FORM_OUTPUT) == (
        "stopped",
        "error: compiler-specific record_info/2 is not supported",
    )
    unresolved = "error: unresolved function `ELDAPv3:decode/2`\n"
    assert otp_coverage.classify_library(1, unresolved) == ("unresolved", "")


def test_tier_of_plans_each_call_group():
    assert otp_coverage.tier_of("string", "split/2") == "A stdlib data"
    assert otp_coverage.tier_of("erlang", "load_nif/2") == "F NIF loading"
    assert otp_coverage.tier_of("ssl", "connect/3") == "E crypto and TLS"
    assert otp_coverage.tier_of("some_app", "f/1") == "Y other OTP apps"


if __name__ == "__main__":
    test_parse_missing_reads_each_unresolved_call_once()
    test_classify_library_separates_language_forms_from_missing_calls()
    test_tier_of_plans_each_call_group()
    print("otp coverage tests passed")

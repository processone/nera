#!/usr/bin/env python3
"""Check how the OTP coverage report reads nera check output, links and plans each library.

Intent: the OTP coverage report must measure what each library's own build
sees (the captain's ask in NERA-730: a reproducible measurement, with the
blockers of each library visible). Each rule has its own test: how nera check
output is classified, how application names are linked, umbrella apps checked
one at a time, corpus.txt fields (defines, ASN.1 pre-generation, header-only
pins, excluded generator modules), the scan's use of those fields, and the
tiers, with tier E split into crypto, public_key and ssl.

The nera check fixtures are lines copied from nera check runs at bfc65401; the
library layouts are copied from the pinned repositories' folder names and files.
"""
import subprocess
import sys
import tempfile
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import otp_coverage  # noqa: E402

ROOT = Path(__file__).resolve().parents[1]
SCAN = ROOT / "scripts" / "otp-coverage" / "scan.escript"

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


def write(path, text=""):
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(text)
    return path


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
    assert otp_coverage.tier_of("some_app", "f/1") == "Y other OTP apps"


def test_tier_e_splits_into_crypto_public_key_and_ssl():
    assert otp_coverage.tier_of("crypto", "hash/2") == "E1 crypto"
    assert otp_coverage.tier_of("public_key", "pem_decode/1") == "E2 public_key"
    assert otp_coverage.tier_of("pubkey_pem", "decode/1") == "E2 public_key"
    assert otp_coverage.tier_of("ssl", "connect/3") == "E3 ssl"
    assert "E crypto and TLS" not in otp_coverage.TIER_ORDER


def test_app_links_read_erlang_mk_project_and_ebin_names():
    with tempfile.TemporaryDirectory() as tmp:
        cowlib = Path(tmp) / "ninenines_cowlib"
        write(cowlib / "Makefile", "PROJECT = cowlib\nPROJECT_VERSION = 2.24.0\n")
        write(cowlib / "include" / "cow_inline.hrl", "-define(COW, 1).\n")
        links = otp_coverage.app_links(cowlib)
        assert links["cowlib"] == cowlib, links
        assert links["ninenines_cowlib"] == cowlib, links

        ranch = Path(tmp) / "ninenines_ranch"
        write(ranch / "ebin" / "ranch.app", "{application, ranch, []}.\n")
        assert otp_coverage.app_links(ranch)["ranch"] == ranch


def test_app_links_map_umbrella_apps_to_their_own_folder():
    with tempfile.TemporaryDirectory() as tmp:
        repo = Path(tmp) / "open-telemetry_opentelemetry-erlang"
        api = repo / "apps" / "opentelemetry_api"
        exporter = repo / "apps" / "opentelemetry_exporter"
        write(api / "src" / "opentelemetry_api.app.src", "{application, opentelemetry_api, []}.\n")
        write(exporter / "src" / "opentelemetry_exporter.app.src", "{application, opentelemetry_exporter, []}.\n")
        links = otp_coverage.app_links(repo)
        assert links["opentelemetry_api"] == api, links
        assert links["opentelemetry_exporter"] == exporter, links


def test_library_units_check_each_umbrella_app_with_its_own_include_first():
    with tempfile.TemporaryDirectory() as tmp:
        repo = Path(tmp) / "open-telemetry_opentelemetry-erlang"
        api = repo / "apps" / "opentelemetry_api"
        sdk = repo / "apps" / "opentelemetry"
        write(api / "src" / "otel_api.erl", "-module(otel_api).\n")
        write(api / "include" / "otel_metrics.hrl", "-define(KIND_COUNTER, 1).\n")
        write(sdk / "src" / "otel_sdk.erl", "-module(otel_sdk).\n")
        write(sdk / "include" / "otel_metrics.hrl", "-define(KIND_COUNTER, 2).\n")
        pin = otp_coverage.Pin("open-telemetry/opentelemetry-erlang", "sha")

        units = {label: (sources, includes) for label, sources, includes in otp_coverage.library_units(pin, repo)}
        assert set(units) == {"apps/opentelemetry_api", "apps/opentelemetry"}, units
        sources, includes = units["apps/opentelemetry_api"]
        assert sources == [api / "src" / "otel_api.erl"], sources
        assert includes[0] == api / "include", includes
        sources, includes = units["apps/opentelemetry"]
        assert includes[0] == sdk / "include", includes


def test_library_units_leave_out_excluded_build_time_modules():
    with tempfile.TemporaryDirectory() as tmp:
        repo = Path(tmp) / "processone_fast_xml"
        write(repo / "src" / "fxml.erl", "-module(fxml).\n")
        write(repo / "src" / "fxml_gen.erl", "-module(fxml_gen).\n")
        write(repo / "src" / "fxml_gen_pt.erl", "-module(fxml_gen_pt).\n")
        pin = otp_coverage.Pin(
            "processone/fast_xml", "sha",
            excludes=(("src/fxml_gen.erl", "generator"), ("src/fxml_gen_pt.erl", "parse transform")),
        )
        ((label, sources, _),) = otp_coverage.library_units(pin, repo)
        assert [s.name for s in sources] == ["fxml.erl"], sources


def test_check_command_passes_each_define_as_nera_d_and_each_include_in_order():
    nera = "/work/nera"
    cmd = otp_coverage.check_command(
        nera,
        [Path("/c/ejabberd/src/mod_x.erl")],
        [Path("/c/ejabberd/include"), Path("/c/ejabberd/src")],
        Path("/work/libs"),
        ("ALL_DEFS=[]", "BUILD_WITHOUT_QUIC"),
    )
    assert cmd[:2] == [nera, "check"], cmd
    defines = [cmd[i + 1] for i, arg in enumerate(cmd) if arg == "-D"]
    assert defines == ["ALL_DEFS=[]", "BUILD_WITHOUT_QUIC"], cmd
    include_values = [cmd[i + 1] for i, arg in enumerate(cmd) if arg == "-I"]
    assert include_values == ["/c/ejabberd/include", "/c/ejabberd/src", "/work/libs"], include_values
    assert cmd[-1] == "/c/ejabberd/src/mod_x.erl", cmd


def test_parse_corpus_reads_each_field_and_skips_comments():
    text = (
        "# a comment line\n"
        "emqx/emqtt b3ef6873d0ad23390cf4a2a4bb605785a4d8c4bb define=BUILD_WITHOUT_QUIC\n"
        "processone/ejabberd 10d2b01f9a1bad75fb7372059bea3befe96aeb3f define=ALL_DEFS=[]\n"
        "processone/xmpp a68c557d6c1e705d6ea8ea28067ab2cdd9a2d350 asn1=asn1/XmppAddr.asn1\n"
        "processone/fast_xml 91a03f8000639eeb4bc4d0401cd12f241f45bedd "
        "\"exclude=src/fxml_gen.erl: build-time code generator (tier T)\"\n"
        "tsloughter/grpcbox d5cbf31010f898622093b134c65aa6e905145884 header-only\n"
    )
    pins = {p.repo: p for p in otp_coverage.parse_corpus(text)}
    assert pins["emqx/emqtt"].defines == ("BUILD_WITHOUT_QUIC",), pins["emqx/emqtt"]
    assert pins["processone/ejabberd"].defines == ("ALL_DEFS=[]",), pins["processone/ejabberd"]
    assert pins["processone/xmpp"].asn1 == ("asn1/XmppAddr.asn1",), pins["processone/xmpp"]
    assert pins["processone/fast_xml"].excludes == (
        ("src/fxml_gen.erl", "build-time code generator (tier T)"),
    ), pins["processone/fast_xml"]
    assert pins["tsloughter/grpcbox"].header_only is True
    assert pins["emqx/emqtt"].header_only is False
    assert pins["processone/xmpp"].name == "processone_xmpp"


def test_parse_corpus_rejects_unknown_fields_and_excludes_without_reason():
    for bad in ("x/y abc flag=on", "x/y abc exclude=src/a.erl", "x/y"):
        try:
            otp_coverage.parse_corpus(bad + "\n")
        except ValueError:
            continue
        raise AssertionError(f"accepted a bad corpus line: {bad!r}")


def test_committed_corpus_pins_grpcbox_as_header_only_and_counts_the_rest():
    pins = otp_coverage.read_pins()
    header_only = [p.repo for p in pins if p.header_only]
    assert header_only == ["tsloughter/grpcbox"], header_only
    counted = [p for p in pins if not p.header_only]
    assert all(not p.header_only for p in counted)
    fast_xml = next(p for p in pins if p.repo == "processone/fast_xml")
    assert [path for path, _ in fast_xml.excludes] == ["src/fxml_gen.erl", "src/fxml_gen_pt.erl"], fast_xml


def test_excluded_rows_print_each_module_with_its_reason():
    pin = otp_coverage.Pin(
        "processone/fast_xml", "sha",
        excludes=(("src/fxml_gen.erl", "generator, needs fxml_gen_pt"),),
    )
    assert otp_coverage.excluded_rows([pin]) == [
        "| processone_fast_xml | src/fxml_gen.erl | generator, needs fxml_gen_pt |"
    ]
    assert otp_coverage.excluded_rows([otp_coverage.Pin("a/b", "sha")]) == ["| - | - | none |"]


def test_pregenerate_compiles_asn1_into_the_library_src_folder():
    with tempfile.TemporaryDirectory() as tmp:
        repo = Path(tmp) / "processone_xmpp"
        write(repo / "asn1" / "Tiny.asn1",
              "Tiny DEFINITIONS AUTOMATIC TAGS ::=\nBEGIN\nMsg ::= SEQUENCE { a INTEGER }\nEND\n")
        write(repo / "src" / "xmpp.erl", "-module(xmpp).\n")
        pin = otp_coverage.Pin("processone/xmpp", "sha", asn1=("asn1/Tiny.asn1",))
        otp_coverage.pregenerate(pin, repo)
        generated = (repo / "src" / "Tiny.erl").read_text()
        assert "-module('Tiny')." in generated, generated[:200]
        assert (repo / "src" / "Tiny.hrl").is_file()
        assert not (repo / "src" / "Tiny.beam").exists()
        assert not (repo / ".nera-asn1").exists()


def test_scan_reads_defines_excludes_and_only_listed_libraries():
    with tempfile.TemporaryDirectory() as tmp:
        corpus = Path(tmp) / "corpus"
        write(corpus / "demo_demo_lib" / "src" / "demo.erl",
              "-module(demo).\n-export([run/0]).\n"
              "-ifdef(BUILD_WITHOUT_QUIC).\nrun() -> filelib:is_file(\"a\").\n"
              "-else.\nrun() -> filelib:wildcard(\"b\").\n-endif.\n")
        write(corpus / "demo_demo_lib" / "src" / "demo_gen.erl",
              "-module(demo_gen).\n-export([gen/0]).\ngen() -> file:consult(\"c\").\n")
        write(corpus / "other_other_lib" / "src" / "other.erl",
              "-module(other).\n-export([x/0]).\nx() -> file:read_file(\"d\").\n")
        pins = [otp_coverage.Pin(
            "demo/demo_lib", "sha", defines=("BUILD_WITHOUT_QUIC",),
            excludes=(("src/demo_gen.erl", "generator"),),
        )]
        spec = Path(tmp) / "spec.tsv"
        otp_coverage.write_scan_spec(pins, spec)
        out = Path(tmp) / "scan.tsv"
        result = subprocess.run(["escript", str(SCAN), str(corpus), str(out), str(spec)],
                                capture_output=True, text=True)
        assert result.returncode == 0, result.stdout + result.stderr
        rows = out.read_text().splitlines()
        calls = {r.split("\t")[4] + "/" + r.split("\t")[1] for r in rows}
        assert "is_file/demo_demo_lib" in calls, rows
        assert "wildcard/demo_demo_lib" not in calls, rows
        assert "consult/demo_demo_lib" not in calls, rows
        assert not any("other_other_lib" in r for r in rows), rows


if __name__ == "__main__":
    test_parse_missing_reads_each_unresolved_call_once()
    test_classify_library_separates_language_forms_from_missing_calls()
    test_tier_of_plans_each_call_group()
    test_tier_e_splits_into_crypto_public_key_and_ssl()
    test_app_links_read_erlang_mk_project_and_ebin_names()
    test_app_links_map_umbrella_apps_to_their_own_folder()
    test_library_units_check_each_umbrella_app_with_its_own_include_first()
    test_library_units_leave_out_excluded_build_time_modules()
    test_check_command_passes_each_define_as_nera_d_and_each_include_in_order()
    test_parse_corpus_reads_each_field_and_skips_comments()
    test_parse_corpus_rejects_unknown_fields_and_excludes_without_reason()
    test_committed_corpus_pins_grpcbox_as_header_only_and_counts_the_rest()
    test_excluded_rows_print_each_module_with_its_reason()
    test_pregenerate_compiles_asn1_into_the_library_src_folder()
    test_scan_reads_defines_excludes_and_only_listed_libraries()
    print("otp coverage tests passed")

#!/usr/bin/env python3
"""Measure the OTP calls of the pinned Erlang library corpus against nera check.

Clones each library in scripts/otp-coverage/corpus.txt at its pinned commit
into a work folder outside the checkout, inventories every OTP call in its
src/ tree (remote calls, fun M:F/A references and auto-imported BIFs), checks
the union of the distinct calls with `nera check`, and runs `nera check` per
library (per umbrella app for umbrella repositories) to find language or
preprocessor blockers. It prints per-library and per-module tables and writes
them, with the raw data, to the output folder.

Each library is checked the way its own build sees it: the defines in
corpus.txt are passed as -D, ASN.1 sources are compiled with erlc first, and
an umbrella app's own include folder comes first. Build-time generator modules
listed as excluded are left out of the scan and the checks; the report prints
each one with its reason.

This needs network access to GitHub and an Erlang/OTP install on PATH. It is a
manual measurement, not a CI job. Rerun it after a re-pin or a compiler change
and quote the difference from the recorded baseline.

Usage:
  scripts/otp_coverage.py [--nera PATH] [--work DIR] [--top N]
"""
import argparse
import collections
import dataclasses
import os
import re
import shlex
import shutil
import subprocess
import sys
import tempfile
from pathlib import Path

REPO = Path(__file__).resolve().parents[1]
DATA = Path(__file__).resolve().parent / "otp-coverage"
SCAN = DATA / "scan.escript"
PINS = DATA / "corpus.txt"

# Module groups used to plan the OTP coverage track. The order matters: the
# cumulative table adds one group at a time, as the roadmap's parts do.
TIER_ORDER = [
    "A stdlib data",
    "B core BIFs and runtime",
    "C behaviours and logger",
    "D files and sockets",
    "E1 crypto",
    "E2 public_key",
    "E3 ssl",
    "F NIF loading",
    "T tooling",
    "X distribution",
    "Y other OTP apps",
]
TIERS = {
    "A stdlib data": "string filename lists orddict dict gb_trees gb_sets ordsets sets proplists calendar io_lib array queue maps base64 uri_string math timer digraph digraph_utils unicode binary json erl_anno io_lib_format",
    "B core BIFs and runtime": "erlang code os init persistent_term ets re io error_logger application erl_error erl_posix_msg",
    "C behaviours and logger": "gen_statem gen_event sys proc_lib supervisor gen_server logger gen logger_std_h logger_disk_log_h logger_filters alarm_handler",
    "D files and sockets": "file filelib inet inet_parse inet_res inet_db gen_tcp gen_udp net zlib",
    "E1 crypto": "crypto",
    "E2 public_key": "public_key pubkey_cert_records pubkey_pbe pubkey_pem PKCS-FRAME",
    "E3 ssl": "ssl",
}
TOOLING_MODULES = set(
    "erl_syntax erl_syntax_lib erl_parse erl_scan compile beam_lib erl_prettypr epp epp_dodger "
    "erl_lint erl_pp erl_eval erl_internal ms_transform cover dbg eprof fprof lcnt trace c ct "
    "erl_types io_lib_pretty qlc".split()
)
DISTRIBUTION_MODULES = set("rpc net_kernel global pg erpc net_adm peer".split())
ERLANG_NIF = {"load_nif/2"}
ERLANG_DISTRIBUTION = {"nodes/0", "monitor_node/2", "get_cookie/0", "spawn/2", "spawn_link/2"}
ERLANG_TRACE = {"trace/3", "trace_pattern/3", "trace_info/2"}
LANGUAGE_FORM_MFA = "erlang:is_record/2"

MISSING_LINE = re.compile(r"^error: (?:unresolved function|function) `([^`:]+):([^`/]+)/(\d+)`")
LIB_TIMEOUT = 600
SKIPPED_DIRS = {"test", "deps", "_build", "examples", "c_src"}


def tier_of(module, fa):
    """Return the tier name that plans an OTP call, or 'Y other OTP apps'."""
    if module == "erlang":
        if fa in ERLANG_NIF:
            return "F NIF loading"
        if fa in ERLANG_DISTRIBUTION:
            return "X distribution"
        if fa in ERLANG_TRACE:
            return "T tooling"
    if module in TOOLING_MODULES:
        return "T tooling"
    if module in DISTRIBUTION_MODULES:
        return "X distribution"
    for tier, modules in TIERS.items():
        if module in modules.split():
            return tier
    return "Y other OTP apps"


def parse_missing(text):
    """Return (missing MFA set, other error lines) from nera check output."""
    missing, other = set(), []
    for line in text.splitlines():
        if not line.startswith("error"):
            continue
        match = MISSING_LINE.match(line)
        if match:
            missing.add(f"{match[1]}:{match[2]}/{match[3]}")
        else:
            other.append(line)
    return missing, other


def classify_library(exit_code, text):
    """Return (status, reason) for one library's `nera check` runs."""
    if exit_code == 0:
        return "clean", ""
    _, other = parse_missing(text)
    if other:
        if other[0].startswith("error: cannot read include file"):
            return "include", other[0]
        return "stopped", other[0]
    if not text.strip():
        return "failed", "no output"
    return "unresolved", ""


ERLANG_RESERVED = set(
    "after and andalso band begin bnot bor bsl bsr bxor case catch cond div end fun if let "
    "not of or orelse receive rem try when xor maybe else".split()
)


def quote_atom(name):
    if re.fullmatch(r"[a-z][a-zA-Z0-9_@]*", name) and name not in ERLANG_RESERVED:
        return name
    return "'" + name.replace("\\", "\\\\").replace("'", "\\'") + "'"


def write_probe(mfas, path):
    """Write one exported function per OTP call; each calls its target."""
    exports, bodies = [], []
    for index, (module, function, arity) in enumerate(mfas, 1):
        args = ", ".join(f"X{i}" for i in range(1, arity + 1))
        exports.append(f"c{index}/{arity}")
        bodies.append(
            f"c{index}({args}) -> {quote_atom(module)}:{quote_atom(function)}({args})."
        )
    text = (
        "-module(nera_probe).\n"
        f"-export([{', '.join(exports)}]).\n"
        + "\n".join(bodies)
        + "\n"
    )
    path.write_text(text)


def run(args, cwd, timeout=None, env=None):
    result = subprocess.run(
        args, cwd=cwd, capture_output=True, text=True, timeout=timeout, env=env
    )
    return result.returncode, result.stdout + result.stderr


@dataclasses.dataclass(frozen=True)
class Pin:
    """One line of corpus.txt: a repository at a commit and how its build sees it."""
    repo: str
    sha: str
    defines: tuple = ()        # NAME or NAME=VALUE, as the library's build sets them (nera -D)
    asn1: tuple = ()           # ASN.1 sources, relative to the repository, compiled with erlc first
    excludes: tuple = ()       # (path relative to the repository, reason) of modules left out
    header_only: bool = False  # a header dependency: linked for include_lib, not counted

    @property
    def name(self):
        return self.repo.replace("/", "_")


def parse_corpus(text):
    """Parse corpus.txt: `repo commit` then optional fields, shell-quoted, `#` comments.

    Fields: define=NAME[=VALUE]; asn1=PATH; exclude="PATH: REASON"; header-only.
    """
    pins = []
    for number, line in enumerate(text.splitlines(), 1):
        try:
            tokens = shlex.split(line, comments=True)
        except ValueError as error:
            raise ValueError(f"corpus.txt line {number}: {error}") from error
        if not tokens:
            continue
        if len(tokens) < 2:
            raise ValueError(f"corpus.txt line {number}: expected a repository and a commit")
        repo, sha, *fields = tokens
        defines, asn1, excludes, header_only = [], [], [], False
        for field in fields:
            if field == "header-only":
                header_only = True
            elif field.startswith("define="):
                defines.append(field[len("define="):])
            elif field.startswith("asn1="):
                asn1.append(field[len("asn1="):])
            elif field.startswith("exclude="):
                path, sep, reason = field[len("exclude="):].partition(":")
                if not sep or not path.strip() or not reason.strip():
                    raise ValueError(f"corpus.txt line {number}: exclude needs 'PATH: REASON'")
                excludes.append((path.strip(), reason.strip()))
            else:
                raise ValueError(f"corpus.txt line {number}: unknown field {field!r}")
        pins.append(Pin(repo, sha, tuple(defines), tuple(asn1), tuple(excludes), header_only))
    return pins


def read_pins():
    return parse_corpus(PINS.read_text())


def clone(repo, sha, dest):
    """Fetch the pinned commit into dest, a fresh git repository."""
    if dest.exists():
        _, head = run(["git", "rev-parse", "HEAD"], dest)
        if head.strip() == sha:
            return
    dest.mkdir(parents=True, exist_ok=True)
    steps = [
        ["git", "init", "-q"],
        ["git", "remote", "add", "origin", f"https://github.com/{repo}.git"],
        ["git", "fetch", "-q", "--depth", "1", "origin", sha],
        ["git", "checkout", "-q", "--detach", "FETCH_HEAD"],
    ]
    for step in steps:
        code, out = run(step, dest)
        if code != 0:
            raise SystemExit(f"{repo}: {' '.join(step)} failed:\n{out}")
    _, head = run(["git", "rev-parse", "HEAD"], dest)
    if head.strip() != sha:
        raise SystemExit(f"{repo}: checked out {head.strip()}, expected {sha}")


def erlang_mk_project(repo_dir):
    """The PROJECT name of an erlang.mk build, which is the application name."""
    makefile = repo_dir / "Makefile"
    if not makefile.is_file():
        return set()
    match = re.search(r"^PROJECT\s*=\s*(\S+)", makefile.read_text(errors="replace"), re.M)
    return {match[1]} if match else set()


def app_roots(repo_dir):
    """The application folders of a repository: each umbrella app, or the repository."""
    apps = repo_dir / "apps"
    if apps.is_dir():
        return sorted(p for p in apps.iterdir() if p.is_dir())
    return [repo_dir]


def app_names(root):
    """Application names an application folder registers, from src/*.app.src and ebin/*.app."""
    names = {p.name[: -len(".app.src")] for p in (root / "src").glob("*.app.src")}
    names |= {p.name[: -len(".app")] for p in (root / "ebin").glob("*.app")}
    return names


def app_links(repo_dir):
    """Map each application name a repository provides to the folder that holds its include/.

    The names come from each app's .app.src or .app, the erlang.mk PROJECT of the
    repository, and its folder name. Umbrella apps map to their own folder.
    """
    links = {}
    for root in [repo_dir, *app_roots(repo_dir)]:
        names = app_names(root)
        if root == repo_dir:
            names |= erlang_mk_project(repo_dir) | {repo_dir.name}
        for name in sorted(names):
            links.setdefault(name, root)
    return links


def folders_named(root, name, repo_dir):
    """Every folder called name under root, outside test, deps and build folders."""
    found = []
    for path in root.rglob(name):
        if path.is_dir() and not set(path.relative_to(repo_dir).parts) & SKIPPED_DIRS:
            found.append(path)
    return sorted(found)


def erl_sources(src_dirs, repo_dir):
    """The .erl files under the src folders, as paths relative to the repository."""
    found = set()
    for src in src_dirs:
        found.update(p for p in src.rglob("*.erl") if not set(p.relative_to(repo_dir).parts) & SKIPPED_DIRS)
    return sorted(found)


def pregenerate(pin, repo_dir, erlc="erlc"):
    """Compile each ASN.1 source with erlc; its .erl and .hrl join the library's src folder."""
    for asn1 in pin.asn1:
        source = repo_dir / asn1
        if not source.is_file():
            raise SystemExit(f"{pin.repo}: ASN.1 source {asn1} is not in the pinned commit")
        out = repo_dir / ".nera-asn1"
        out.mkdir(exist_ok=True)
        code, text = run([erlc, "-o", str(out), str(source)], repo_dir)
        if code != 0:
            raise SystemExit(f"{pin.repo}: erlc failed on {asn1}:\n{text}")
        target = repo_dir / "src"
        for generated in out.iterdir():
            if generated.suffix in {".erl", ".hrl"}:
                shutil.copy2(generated, target / generated.name)
        shutil.rmtree(out)


def excluded_paths(pin):
    return {path for path, _ in pin.excludes}


def library_units(pin, repo_dir):
    """Return the nera check runs of a library as (label, sources, include dirs).

    An umbrella repository is checked one app at a time, the app's own include
    folder first; a plain repository is checked once with all its src folders.
    """
    skipped = excluded_paths(pin)
    repo_incs = folders_named(repo_dir, "include", repo_dir)
    apps = repo_dir / "apps"
    roots = sorted(p for p in apps.iterdir() if p.is_dir()) if apps.is_dir() else [repo_dir]
    units = []
    for root in roots:
        srcs = folders_named(root, "src", repo_dir)
        sources = [s for s in erl_sources(srcs, repo_dir) if s.relative_to(repo_dir).as_posix() not in skipped]
        if not sources:
            continue
        own = folders_named(root, "include", repo_dir) if root != repo_dir else []
        includes = own + srcs + [inc for inc in repo_incs if inc not in own]
        units.append((root.relative_to(repo_dir).as_posix() or ".", sources, includes))
    return units


def check_command(nera, unit_sources, unit_includes, libs, defines):
    cmd = [nera, "check", "--no-warnings"]
    for define in defines:
        cmd += ["-D", define]
    for inc in unit_includes + [libs]:
        cmd += ["-I", str(inc)]
    cmd += [str(s) for s in unit_sources]
    return cmd


def excluded_rows(pins):
    """Report table rows for the build-time modules each library leaves out."""
    rows = [f"| {pin.name} | {path} | {reason} |" for pin in pins for path, reason in pin.excludes]
    return rows or ["| - | - | none |"]


def write_scan_spec(pins, path):
    """Rows of `library<TAB>kind<TAB>value` that scan.escript reads for each library."""
    rows = []
    for pin in pins:
        if pin.header_only:
            continue
        rows.append(f"{pin.name}\tlibrary\t")
        rows += [f"{pin.name}\tdefine\t{define}" for define in pin.defines]
        rows += [f"{pin.name}\texclude\t{path}" for path, _ in pin.excludes]
    path.write_text("\n".join(rows) + "\n")


def erlang_version():
    _, out = run(
        ["erl", "-noshell", "-eval",
         'io:format("~s", [erlang:system_info(otp_release)]), halt().'],
        None,
    )
    return out.strip()


def nera_version(nera):
    _, out = run([nera, "--version"], None)
    return out.strip()


def main():
    os.environ.setdefault("GIT_TERMINAL_PROMPT", "0")
    parser = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    parser.add_argument("--nera", default=str(REPO / "target" / "release" / "nera"),
                        help="nera binary to measure (default: the release build)")
    parser.add_argument("--work", help="work folder outside the checkout; reused if present")
    parser.add_argument("--top", type=int, default=40,
                        help="modules shown in the per-module table")
    args = parser.parse_args()

    nera = str(Path(args.nera).resolve())
    if not Path(nera).is_file():
        raise SystemExit(f"nera binary not found: {nera}. Run cargo build --release --locked first.")
    work = Path(args.work).resolve() if args.work else Path(tempfile.mkdtemp(prefix="nera-otp-coverage-"))
    if REPO in [work, *work.parents]:
        raise SystemExit("the work folder must be outside the checkout")
    corpus, libs, out = work / "corpus", work / "libs", work / "out"
    for folder in (corpus, libs, out):
        folder.mkdir(parents=True, exist_ok=True)

    pins = read_pins()
    counted = [p for p in pins if not p.header_only]
    for pin in pins:
        clone(pin.repo, pin.sha, corpus / pin.name)
    for pin in pins:
        pregenerate(pin, corpus / pin.name)
    for pin in pins:
        for name, root in app_links(corpus / pin.name).items():
            link = libs / name
            if not link.exists():
                link.symlink_to(root)

    env = dict(os.environ, ERL_LIBS=str(libs))
    scan_tsv, spec = out / "scan.tsv", out / "scan-spec.tsv"
    write_scan_spec(pins, spec)
    code, text = run(["escript", str(SCAN), str(corpus), str(scan_tsv), str(spec)], work, env=env)
    if code != 0:
        raise SystemExit(f"scan failed:\n{text}")

    libraries = [p.name for p in counted]
    called = collections.defaultdict(set)      # MFA -> libraries
    sites = collections.Counter()              # MFA -> call sites
    lib_called = collections.defaultdict(set)  # library -> MFAs
    parse_errors = []
    for line in scan_tsv.read_text().splitlines():
        fields = line.split("\t")
        if fields[0] == "parse_error":
            parse_errors.append(fields[1:3])
            continue
        kind, lib, _, module, function, arity = fields
        if function == "behaviour_info":
            continue
        mfa = f"{module}:{function}/{arity}"
        called[mfa].add(lib)
        lib_called[lib].add(mfa)
        sites[mfa] += 1

    all_mfas = sorted(called)
    probed = [m for m in all_mfas if m != LANGUAGE_FORM_MFA]
    probe_mfas = []
    for mfa in probed:
        module, rest = mfa.split(":", 1)
        function, arity = rest.rsplit("/", 1)
        probe_mfas.append((module, function, int(arity)))
    probe_dir = work / "probe"
    probe_dir.mkdir(exist_ok=True)
    write_probe(probe_mfas, probe_dir / "nera_probe.erl")
    code, probe_out = run([nera, "check", "--no-warnings", "nera_probe.erl"], probe_dir)
    (out / "probe-check.out").write_text(probe_out)
    missing, other = parse_missing(probe_out)
    if other:
        raise SystemExit(f"unexpected nera check output on the probe ({len(other)} lines), see {out / 'probe-check.out'}")
    if code == 0 or not missing:
        raise SystemExit("nera check did not report the probe's missing calls")

    lib_status = {}
    libcheck = out / "libcheck"
    libcheck.mkdir(exist_ok=True)
    for pin in counted:
        repo_dir = corpus / pin.name
        codes, texts = [], []
        for label, sources, includes in library_units(pin, repo_dir):
            cmd = check_command(nera, sources, includes, libs, pin.defines)
            try:
                unit_code, unit_text = run(cmd, work, timeout=LIB_TIMEOUT)
            except subprocess.TimeoutExpired:
                unit_code, unit_text = -1, "timeout"
            codes.append(unit_code)
            texts.append(f"# {label}\n{unit_text}")
        code = 0 if codes and all(c == 0 for c in codes) else 1
        text = "".join(texts)
        (libcheck / f"{pin.name}.out").write_text(text)
        lib_status[pin.name] = (code, classify_library(code, text))

    tier_of_mfa = {m: tier_of(m.split(":", 1)[0], m.split(":", 1)[1]) for m in all_mfas}
    lib_missing = {lib: {m for m in lib_called[lib] if m in missing} for lib in libraries}
    resolved = [l for l in libraries if not lib_missing[l] and lib_status[l][0] == 0]
    stopped = [l for l in libraries if lib_status[l][1][0] == "stopped"]
    include_stopped = [l for l in libraries if lib_status[l][1][0] == "include"]

    lines = []
    emit = lines.append
    emit("# OTP coverage report")
    emit("")
    emit(f"- nera: `{nera_version(nera)}`, OTP {erlang_version()}, {sys.platform}")
    emit(f"- Libraries: {len(libraries)} at pinned commits from `scripts/otp-coverage/corpus.txt`")
    emit(f"- Header-only dependency pins, linked and not counted: {', '.join(p.repo for p in pins if p.header_only) or 'none'}")
    emit(f"- Parse errors while scanning: {len(parse_errors)}")
    emit(f"- Distinct OTP functions called: {len(all_mfas)} (behaviour callbacks excluded)")
    emit(f"- Language form, not probed: `{LANGUAGE_FORM_MFA}` ({sum(LANGUAGE_FORM_MFA in lib_called[l] for l in libraries)} libraries)")
    emit(f"- Probed: {len(probed)}; missing in `nera check`: {len(missing)}")
    emit(f"- Libraries fully resolved (no missing call and clean `nera check`): {len(resolved)} of {len(libraries)}")
    emit(f"- Libraries stopped by a language or preprocessor error: {len(stopped)} of {len(libraries)}")
    emit(f"- Libraries stopped on an include file this check cannot find: {len(include_stopped)} of {len(libraries)}")
    emit("")
    emit("## Excluded build-time modules")
    emit("")
    emit("| Library | Module | Reason |")
    emit("| --- | --- | --- |")
    for row in excluded_rows(counted):
        emit(row)
    emit("")
    emit("## Tiers")
    emit("")
    emit("| Tier | Missing functions | Libraries needing it |")
    emit("| --- | ---: | ---: |")
    tier_fns = collections.defaultdict(set)
    tier_libs = collections.defaultdict(set)
    for mfa in missing:
        tier_fns[tier_of_mfa[mfa]].add(mfa)
        for lib in called[mfa]:
            tier_libs[tier_of_mfa[mfa]].add(lib)
    for tier in TIER_ORDER:
        emit(f"| {tier} | {len(tier_fns[tier])} | {len(tier_libs[tier])} |")
    emit("")
    emit("Libraries fully resolved once each tier and the ones before it are done:")
    emit("")
    emit("| Through tier | Libraries resolved |")
    emit("| --- | ---: |")
    done = set()
    for tier in TIER_ORDER:
        done.add(tier)
        ok = [l for l in libraries if all(tier_of_mfa[m] in done for m in lib_missing[l])]
        emit(f"| {tier} | {len(ok)} |")
    emit("")
    emit("## Libraries")
    emit("")
    emit("| Library | OTP functions | Missing | Tiers with missing calls | `nera check` | First blocker |")
    emit("| --- | ---: | ---: | --- | --- | --- |")
    for lib in libraries:
        code, (status, reason) = lib_status[lib]
        tiers = sorted({tier_of_mfa[m] for m in lib_missing[lib]})
        emit(f"| {lib} | {len(lib_called[lib])} | {len(lib_missing[lib])} | {', '.join(t.split()[0] for t in tiers) or '-'} | {status} (exit {code}) | {reason or '-'} |")
    emit("")
    emit(f"## Modules with the most missing functions (top {args.top})")
    emit("")
    emit("| Module | Tier | Missing functions | Libraries calling a missing function |")
    emit("| --- | --- | ---: | ---: |")
    per_module = collections.defaultdict(set)
    module_libs = collections.defaultdict(set)
    for mfa in missing:
        module = mfa.split(":", 1)[0]
        per_module[module].add(mfa)
        module_libs[module] |= called[mfa]
    ranked = sorted(per_module, key=lambda m: (-len(per_module[m]), m))
    for module in ranked[: args.top]:
        tier = tier_of_mfa[next(iter(per_module[module]))]
        emit(f"| {module} | {tier} | {len(per_module[module])} | {len(module_libs[module])} |")
    report = "\n".join(lines) + "\n"
    (out / "report.md").write_text(report)
    (out / "missing.txt").write_text("\n".join(sorted(missing)) + "\n")
    (out / "mfas.tsv").write_text("".join(
        f"{mfa}\t{sites[mfa]}\t{','.join(sorted(called[mfa]))}\n" for mfa in all_mfas))
    sys.stdout.write(report)
    print(f"\nWork folder (disposable, outside the checkout): {work}")
    print(f"Full tables and raw output: {out}")


if __name__ == "__main__":
    main()

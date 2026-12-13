#!/usr/bin/env python3
"""Check PropEr properties on BEAM and natively, from original PropEr sources.

Nera applies PropEr's vararg and proper_transformer parse transforms itself,
so the native build reads the pinned checkout as it is. The BEAM reference
compiles the same sources with erlc into the work directory.
"""
import argparse
import hashlib
import json
import os
from pathlib import Path
import platform
import re
import subprocess

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[2]
PIN = '5640d0715d4b346676267504d8e84398e2a29f75'  # PropEr 1.5.0
PROBE = HERE/'proper_fun_probe.erl'
PROBE_DONE = 'PROBE_DONE'
# The probe's fourth property is false on purpose; arity 21 is past PropEr's
# limit, so its generator gives {error,arity_limit} instead of a function.
PROBE_EXPECTED = {
    'proper_fun_probe:prop_function0_returns_atom': 'true',
    'proper_fun_probe:prop_function1_never_negative': 'false',
    'proper_fun_probe:prop_function20_takes_twenty': 'true',
    'proper_fun_probe:prop_function21_past_limit': '{error,arity_limit}',
    'proper_fun_probe:prop_function2_is_pure': 'true',
}
TYPE_PROBE = HERE/'proper_type_probe.erl'
TYPE_PROBE_EXPECTED = {
    'proper_type_probe:prop_message_matches_declarations': 'true',
    'proper_type_probe:prop_message_is_never_delivered': 'false',
    'proper_type_probe:prop_macro_uses_each_argument': 'true',
    'proper_type_probe:prop_macro_uses_expanded_line': 'true',
    'proper_type_probe:prop_opaque_uses_constructor': 'true',
    'proper_type_probe:prop_opaque_requires_constructor_spec': 'true',
    'proper_type_probe:prop_opaque_requires_all_constructor_specs': 'false',
}
TYPE_PROBE_NATIVE_EXPECTED = {
    **TYPE_PROBE_EXPECTED,
    'proper_type_probe:prop_opaque_requires_constructor_spec':
        '{error,{typeserver,{missing_constructor_specs,{proper_opaque_session,pending_session,0}}}}',
    'proper_type_probe:prop_opaque_requires_all_constructor_specs':
        '{error,{typeserver,{missing_constructor_specs,{proper_opaque_session,resumed_session,0}}}}',
}
TESTING = re.compile(r'^Testing (\w+):(\w+)/0$')
RESULT = re.compile(r'^RESULT:(\w+):(\w+):(.+)$')


def sha(path):
    return hashlib.sha256(Path(path).read_bytes()).hexdigest()


def verdicts(out, done):
    """Read a driver's output as {"module:property": verdict}.

    A property the driver started without printing its verdict stopped the
    run; it reads as "stopped". Returns (verdicts, complete), where complete
    says the driver printed its done marker once. Raises ValueError when a
    property's verdict appears twice.
    """
    found = {}
    started = None
    for line in out.splitlines():
        testing = TESTING.match(line)
        if testing:
            started = testing[1]+':'+testing[2]
        result = RESULT.match(line)
        if result:
            name = result[1]+':'+result[2]
            if name in found:
                raise ValueError('repeated verdict for '+name)
            found[name] = result[3]
            started = None
    complete = out.splitlines().count(done) == 1
    if started is not None and not complete:
        found[started] = 'stopped'
    return found, complete


class Session:
    """Commands and facts of one run, recorded for the evidence file.

    Recorded text names the work directory, the checkouts and the home
    folder by placeholders, so the evidence holds no local paths.
    """

    def __init__(self, work, scope, names):
        self.work = work
        self.env = {key: value for key, value in os.environ.items()
                    if key not in ('ERL_FLAGS', 'ERL_AFLAGS', 'ERL_ZFLAGS', 'ERL_LIBS')}
        self.env['ERL_LIBS'] = str(work/'lib')
        self.names = sorted(((str(path), name) for path, name in names.items()),
                            key=lambda item: -len(item[0]))
        self.names.append((str(Path.home()), '~'))
        self.report = {'status': 'blocked', 'scope': scope, 'commands': []}

    def redact(self, text):
        for path, name in self.names:
            text = text.replace(path, name)
        return text

    def run(self, label, argv, cwd=None, timeout=600):
        cwd = cwd or self.work
        argv = [str(arg) for arg in argv]
        try:
            result = subprocess.run(argv, cwd=cwd, env=self.env, capture_output=True,
                                    text=True, errors='replace', timeout=timeout)
            code, out, err = result.returncode, result.stdout, result.stderr
        except subprocess.TimeoutExpired as error:
            code = 'timeout'
            out = error.stdout.decode(errors='replace') if error.stdout else ''
            err = error.stderr.decode(errors='replace') if error.stderr else ''
        self.report['commands'].append({
            'label': label, 'argv': [self.redact(arg) for arg in argv],
            'cwd': self.redact(str(cwd)), 'returncode': code,
            'stdout': self.redact(out), 'stderr': self.redact(err)})
        return code, out

    def require(self, label, argv, cwd=None):
        code, out = self.run(label, argv, cwd)
        if code != 0:
            raise RuntimeError(label+' failed with '+str(code))
        return out.strip()


def external_work(work, sources, parser):
    work = work.resolve()
    for source in (ROOT, *sources):
        if work == source or source in work.parents or work in source.parents:
            parser.error('the work directory must be separate from the repository and checkouts')
    work.mkdir(parents=True, exist_ok=True)
    if any(work.iterdir()):
        parser.error('use an empty work directory')
    return work


def pristine(session, label, checkout, commit):
    head = session.require(label+'-revision', ['git', '-C', checkout, 'rev-parse', 'HEAD'])
    status = session.require(label+'-status', ['git', '-C', checkout, 'status', '--porcelain',
                                               '--untracked-files=all', '--ignored'])
    if head != commit or status:
        raise RuntimeError('requires the pinned, pristine '+label+' checkout')


def record_tools(session, nera, drivers):
    report = session.report
    report['platform'] = platform.platform()
    report['otp'] = session.require('otp-version', ['erl', '-noshell', '-eval',
        'io:format("~s", [erlang:system_info(system_version)]), halt().'])
    report['nera_commit'] = session.require('nera-commit', ['git', '-C', ROOT, 'rev-parse', 'HEAD'])
    report['nera_worktree_status'] = session.require('nera-status', ['git', '-C', ROOT, 'status', '--porcelain'])
    report['nera_version'] = session.require('nera-version', [nera, '--version'])
    report['nera_sha256'] = sha(nera)
    report['harness_sha256'] = {path.name: sha(path) for path in (Path(__file__).resolve(), *drivers)}


def build_proper_beam(session, proper):
    """Compile PropEr for BEAM into work/lib/proper, found through ERL_LIBS.

    vararg is compiled first: proper_gen's compilation runs it.
    """
    app = session.work/'lib'/'proper'
    ebin = app/'ebin'
    ebin.mkdir(parents=True)
    (app/'include').symlink_to(proper/'include', target_is_directory=True)
    session.require('beam-proper-vararg', ['erlc', '-W0', '-I', proper/'include', '-o', ebin,
                                           proper/'src'/'vararg.erl'])
    session.require('beam-proper', ['erlc', '-W0', '+debug_info', '-I', proper/'include', '-pa', ebin,
                                    '-o', ebin, *sorted((proper/'src').glob('*.erl'))])


def native_project(directory, name, entry, proper, include=()):
    directory.mkdir(parents=True)
    config = ('[project]\nname = '+json.dumps(name)+'\nentry = '+json.dumps(entry)+'\n'
              'output = '+json.dumps(name)+'\ndefer_undefined = true\n')
    if include:
        config += 'include = '+json.dumps([str(path) for path in include])+'\n'
    config += '\n[deps]\nproper = { path = '+json.dumps(str(proper))+' }\n'
    (directory/'nera.toml').write_text(config)


def compare(session, beam_out, native_out, done, expected=None, *, native_expected=None):
    beam, beam_complete = verdicts(beam_out, done)
    native, native_complete = verdicts(native_out, done)
    names = sorted(set(beam) | set(native) | set(expected or {}))
    report = session.report
    report['beam_complete'] = beam_complete
    report['native_complete'] = native_complete
    report['verdicts'] = {name: {'beam': beam.get(name, 'not reached'),
                                 'native': native.get(name, 'not reached')} for name in names}
    report['summary'] = {
        'properties': len(names),
        'beam_true': sum(beam.get(name) == 'true' for name in names),
        'native_true': sum(native.get(name) == 'true' for name in names),
        'differing': [name for name in names if beam.get(name) != native.get(name)],
    }
    if expected is not None:
        report['expected'] = expected
        if native_expected is not None:
            report['native_expected'] = native_expected
        return (beam_complete and native_complete and beam == expected
                and native == (expected if native_expected is None else native_expected))
    return (beam_complete and native_complete and beam == native
            and set(beam.values()) == {'true'})


def write(session, path):
    path.write_text(json.dumps(session.report, indent=2)+'\n')
    print(json.dumps({key: session.report.get(key) for key in ('status', 'summary', 'blocker')}))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--proper', type=Path, required=True, help='pinned, pristine PropEr checkout')
    parser.add_argument('--nera', type=Path, required=True, help='nera compiler')
    parser.add_argument('--work-dir', type=Path, required=True, help='empty directory outside both trees')
    parser.add_argument('--probe', choices=('functions', 'native-types'), default='functions')
    args = parser.parse_args()
    proper, nera = args.proper.resolve(), args.nera.resolve()
    work = external_work(args.work_dir, (proper,), parser)
    if args.probe == 'native-types':
        sources = (TYPE_PROBE, HERE/'proper_type_wire.erl', HERE/'proper_opaque_session.erl')
        expected = TYPE_PROBE_EXPECTED
        native_expected = TYPE_PROBE_NATIVE_EXPECTED
        scope = 'PropEr local, remote and opaque type declarations from original sources'
    else:
        sources = (PROBE,)
        expected = PROBE_EXPECTED
        native_expected = None
        scope = 'PropEr generated functions at arities 0, 1, 2, 20 and 21, from original PropEr sources'
    name = sources[0].stem
    entry = name+':start'
    session = Session(work, scope, {work: '$WORK', proper: '$PROPER', nera: '$NERA', ROOT: '$NERA_SOURCE'})
    session.report['proper_pin'] = PIN
    try:
        pristine(session, 'proper', proper, PIN)
        record_tools(session, nera, sources)
        build_proper_beam(session, proper)
        beam = work/'beam'
        beam.mkdir()
        session.require('beam-probe-build', ['erlc', '+debug_info', '-o', beam, *sources])
        beam_code, beam_out = session.run('beam-run', ['erl', '-noshell', '-pa', beam, '-eval',
                                                       entry+'(), halt().'])
        project = work/'native'
        native_project(project, name, entry, proper)
        for source in sources:
            (project/source.name).write_text(source.read_text())
        session.require('native-dependencies', [nera, 'deps', 'get'], project)
        session.require('native-build', [nera, 'build', *(s.name for s in sources), '-e', entry,
                                         '-o', name, '--no-warnings'], project)
        native_code, native_out = session.run('native-run', [project/name], project)
        passed = compare(session, beam_out, native_out, PROBE_DONE, expected,
                         native_expected=native_expected) and beam_code == native_code == 0
        pristine(session, 'proper-after', proper, PIN)
        session.report['status'] = 'passed' if passed else 'failed'
    except (OSError, RuntimeError) as error:
        session.report['blocker'] = str(error)
    write(session, work/'report.json')
    return 0 if session.report['status'] == 'passed' else 1


if __name__ == '__main__':
    raise SystemExit(main())

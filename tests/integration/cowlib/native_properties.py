#!/usr/bin/env python3
"""Check every Cowlib property on BEAM and natively, from original Cowlib and PropEr sources.

Properties are found and checked as erlang.mk's proper target does, through
cowlib_properties.erl. The BEAM reference compiles Cowlib with -DTEST=1 and
+debug_info, as erlang.mk's test build does. Nera has no -D option, so the
native project gets copies of Cowlib's modules that define TEST after their
-module attribute; nothing else in them changes. PropEr's parse transforms
run in Nera itself on both PropEr and Cowlib.
"""
import argparse
from pathlib import Path
import re
import sys

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE.parent/'proper'))
from original_sources import (PIN as PROPER_PIN, ROOT, Session, build_proper_beam, compare,
                              external_work, native_project, pristine, record_tools, sha, write)
from runner import PIN_FILES, load_pin

DRIVER = HERE/'cowlib_properties.erl'
DONE = 'COWLIB_PROPERTIES_DONE'


def driver_modules():
    listed = re.search(r'-define\(MODULES,\s*\[([^\]]*)\]\)', DRIVER.read_text())
    return [name.strip() for name in listed[1].split(',')]


def with_test_defined(source, module):
    attribute = '-module('+module+').\n'
    if source.count(attribute) != 1:
        raise RuntimeError('unexpected -module attribute in '+module)
    return source.replace(attribute, attribute+'-define(TEST, 1).\n', 1)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--upstream', type=Path, required=True, help='pinned, pristine Cowlib checkout')
    parser.add_argument('--proper', type=Path, required=True, help='pinned, pristine PropEr checkout')
    parser.add_argument('--nera', type=Path, required=True, help='nera compiler')
    parser.add_argument('--work-dir', type=Path, required=True, help='empty directory outside all trees')
    parser.add_argument('--pin', choices=sorted(PIN_FILES), default='2.22.0',
                        help='Cowlib pin the --upstream checkout must match (default: 2.22.0)')
    args = parser.parse_args()
    upstream, proper, nera = args.upstream.resolve(), args.proper.resolve(), args.nera.resolve()
    work = external_work(args.work_dir, (upstream, proper), parser)
    session = Session(work, 'Every Cowlib property, found as erlang.mk does and checked with '
                      'proper:quickcheck/2 at 100 tests, from original Cowlib and PropEr sources',
                      {work: '$WORK', upstream: '$COWLIB', proper: '$PROPER', nera: '$NERA',
                       ROOT: '$NERA_SOURCE'})
    pin = load_pin(args.pin)
    session.report.update(cowlib_pin=pin, proper_pin=PROPER_PIN)
    try:
        pristine(session, 'cowlib', upstream, pin['commit'])
        pristine(session, 'proper', proper, PROPER_PIN)
        record_tools(session, nera, (DRIVER, Path(__file__).resolve()))
        sources = sorted((upstream/'src').glob('*.erl'))
        modules = [source.stem for source in sources]
        if modules != driver_modules():
            raise RuntimeError('the driver lists other modules than the checkout')
        session.report['cowlib_sources'] = {source.name: sha(source) for source in sources}
        session.report['inventory'] = {source.stem: re.findall(r'^(prop_\w+)\(\) ->', source.read_text(), re.M)
                                       for source in sources}
        build_proper_beam(session, proper)
        beam = work/'beam'
        beam.mkdir()
        session.require('beam-cowlib', ['erlc', '-W0', '+debug_info', '-DTEST=1', '-I', upstream/'include',
                                        '-I', upstream/'src', '-o', beam, *sources, DRIVER])
        _, beam_out = session.run('beam-run', ['erl', '-noshell', '-pa', beam, '-eval',
                                               'cowlib_properties:start(), halt().'])
        project = work/'native'
        native_project(project, 'cowlib_properties', 'cowlib_properties:start', proper,
                       include=(upstream/'include', upstream/'src'))
        (project/'src').mkdir()
        for source in sources:
            (project/'src'/source.name).write_text(with_test_defined(source.read_text(), source.stem))
        (project/'src'/DRIVER.name).write_text(DRIVER.read_text())
        session.require('native-dependencies', [nera, 'deps', 'get'], project)
        session.require('native-build', [nera, 'build', '--no-warnings'], project)
        _, native_out = session.run('native-run', [project/'cowlib_properties'], project)
        expected = [module+':'+name for module, names in session.report['inventory'].items() for name in names]
        passed = compare(session, beam_out, native_out, DONE)
        if sorted(session.report['verdicts']) != sorted(expected):
            raise RuntimeError('the runs checked other properties than the sources define')
        pristine(session, 'cowlib-after', upstream, pin['commit'])
        pristine(session, 'proper-after', proper, PROPER_PIN)
        session.report['status'] = 'passed' if passed else 'failed'
    except (OSError, RuntimeError) as error:
        session.report['blocker'] = str(error)
    write(session, work/'report.json')
    return 0 if session.report['status'] == 'passed' else 1


if __name__ == '__main__':
    raise SystemExit(main())

#!/usr/bin/env python3
"""Compile and run using only an unpacked native distribution and system tools.

Usage: python3 scripts/test-dist.py dist/nera-VERSION-TARGET.tar.gz
Also accepts native Windows ZIPs. Run on the advertised target with its linker.
"""
import argparse
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import zipfile


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("archive", type=Path)
    parser.add_argument("--expect-version", help="expected CLI version, without a tag suffix")
    parser.add_argument("--suite-root", type=Path, help="also run the native suite from this checkout")
    args = parser.parse_args()
    archive = args.archive.resolve()
    with tempfile.TemporaryDirectory(prefix="nera installed smoke ") as temporary:
        root = Path(temporary)
        installed = root / "installed"
        installed.mkdir()
        if archive.suffix == ".zip":
            with zipfile.ZipFile(archive) as bundle:
                bundle.extractall(installed)
        else:
            subprocess.run(["tar", "xzf", archive, "-C", installed], check=True)
        prefixes = list(installed.iterdir())
        assert len(prefixes) == 1, prefixes
        binary = prefixes[0] / "bin" / ("nera.exe" if os.name == "nt" else "nera")
        work = root / "work"
        work.mkdir()
        cache = root / "empty-cache"
        cache.mkdir(mode=0o700)
        env = dict(os.environ, TMPDIR=str(cache), TMP=str(cache), TEMP=str(cache))
        if args.expect_version:
            version = subprocess.check_output([binary, "--version"], cwd=work, env=env,
                                              text=True, timeout=30).strip()
            assert version == f"nera {args.expect_version}", version
            print(f"unpacked CLI: {version}", flush=True)
        library_dir = prefixes[0] / "lib"
        runtime_names = ("nera_runtime.lib", "libnera_runtime.a") if os.name == "nt" else ("libnera_runtime.a",)
        library = next((library_dir / name for name in runtime_names if (library_dir / name).is_file()), None)
        assert library is not None, f"distribution is missing its external runtime in {library_dir}"
        source = work / "preview_smoke.erl"
        source.write_text('''-module(preview_smoke).
-export([start/0]).
start() ->
    [3,2,1] = lists:reverse([1,2,3]),
    <<"Zg==">> = base64:encode(<<"f">>, #{}),
    %% Cross a native encoder slice boundary through the installed stdlib.
    Prefix = binary:copy(<<"AAAA">>, 16384),
    Expected = <<Prefix/binary,"AA==">>,
    Expected = base64:encode(binary:copy(<<0>>, 49153), #{}),
    Raw = binary:copy(<<0>>, 49153),
    Raw = base64:decode(Expected, #{}),
    Raw = base64:decode(binary_to_list(Expected), #{}),
    try base64:decode(lists:duplicate(16384,32)++[512], #{}) of
        _ -> error(expected_bad_list_decode)
    catch error:badarg -> ok end,
    Space = binary:copy(<<32>>, 65536),
    try base64:decode(<<Space/binary,"Y===">>, #{}) of
        _ -> error(expected_bad_decode)
    catch error:badarith -> ok end,
    io:format("installed preview ok~n").
''')
        executable = work / ("preview-smoke.exe" if os.name == "nt" else "preview-smoke")
        def compile_and_run(installed_runtime=None):
            executable.unlink(missing_ok=True)
            build = subprocess.run([binary, "build", source, "-e", "preview_smoke:start", "-o", executable],
                                   cwd=work, env=env, stderr=subprocess.PIPE, encoding="utf-8", timeout=120)
            print(build.stderr, end="", file=sys.stderr)
            build.check_returncode()
            prefix = "Linking with runtime: "
            paths = [Path(line[len(prefix):]) for line in build.stderr.splitlines() if line.startswith(prefix)]
            assert len(paths) == 1, paths
            linked_runtime = paths[0].resolve(strict=True)
            if installed_runtime is not None:
                assert linked_runtime.samefile(installed_runtime), f"expected packaged runtime, linked {linked_runtime}"
            else:
                # Windows can report the same directory with short and extended paths.
                assert any(parent.samefile(cache) for parent in linked_runtime.parents), (
                    f"expected extracted runtime, linked {linked_runtime}"
                )
            result = subprocess.run([executable], cwd=work, env=env, check=True,
                                    capture_output=True, text=True, timeout=30)
            assert result.stdout == "installed preview ok\n", result
            mode = "installed library" if installed_runtime is not None else "embedded library"
            print(f"{mode}: {result.stdout}", end="", flush=True)

        compile_and_run(library)
        # Move the library out of the installation to force embedded lookup.
        saved_library = library.rename(root / library.name)
        for path in cache.iterdir():
            if path.is_file():
                path.unlink()
        compile_and_run()

        if args.suite_root:
            suite_root = args.suite_root.resolve()
            if not any((suite_root / "tests").glob("*.erl")):
                parser.error("--suite-root must contain the native Erlang fixtures under tests/")
            saved_library.rename(library)
            subprocess.run([binary, "test", "-j", "1", "--timeout", "30"],
                           cwd=suite_root, env=env, check=True)


if __name__ == "__main__":
    main()

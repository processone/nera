#!/usr/bin/env python3
"""Check that `nera build` registers the specification of every application it compiles.

A project with a `src/*.app.src` (with a callback module) and a dependency with
neither `mod` nor a callback module is built into one native program. The
program starts the project through ensure_all_started/1 without loading a spec
by hand, then checks that the library dependency started with no process.
    python3 scripts/test-app-specs.py [--nera /absolute/path/to/nera]
"""
import argparse
import subprocess
import tempfile
from pathlib import Path

APP_SRC = """{application, demoapp, [
    {description, "demo"}, {vsn, "1.0.0"}, {registered, [demoapp_sup]},
    {applications, [kernel, stdlib, ssl, demolib]},
    {mod, {demoapp_app, []}}, {env, [{greeting, hello}]}
]}.
"""
LIB_APP_SRC = "{application, demolib, [{description, \"lib\"}, {vsn, \"2.0.0\"}, {modules, [demolib]}]}.\n"
CALLBACK = """-module(demoapp_app).
-behaviour(application).
-export([start/2, stop/1]).
start(_Type, _Args) -> demoapp_sup:start_link().
stop(_State) -> ok.
"""
SUP = """-module(demoapp_sup).
-behaviour(supervisor).
-export([start_link/0, init/1]).
start_link() -> supervisor:start_link({local, demoapp_sup}, ?MODULE, []).
init([]) -> {ok, {{one_for_one, 1, 5}, []}}.
"""
LIB = """-module(demolib).
-export([value/0]).
value() -> 42.
"""
MAIN = """-module(demo_main).
-export([start/0]).
start() ->
    {ok, Started} = application:ensure_all_started(demoapp),
    [demoapp, demolib] = lists:sort(Started),
    true = is_pid(whereis(demoapp_sup)),
    {ok, hello} = application:get_env(demoapp, greeting),
    {ok, "2.0.0"} = application:get_key(demolib, vsn),
    Running = [A || {A, _, _} <- application:which_applications()],
    true = lists:member(demolib, Running),
    ok = application:stop(demolib),
    false = lists:member(demolib, [A || {A, _, _} <- application:which_applications()]),
    {ok, [demolib]} = application:ensure_all_started(demolib),
    io:format("app specs ok~n").
"""


def write(path, text):
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(text)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--nera", type=Path, default=Path("target/release/nera"))
    args = parser.parse_args()
    nera = args.nera.resolve()
    with tempfile.TemporaryDirectory(prefix="nera app specs ") as temporary:
        project = Path(temporary)
        write(project / "src/demoapp.app.src", APP_SRC)
        write(project / "src/demoapp_app.erl", CALLBACK)
        write(project / "src/demoapp_sup.erl", SUP)
        write(project / "src/demo_main.erl", MAIN)
        write(project / "deps/demolib/src/demolib.app.src", LIB_APP_SRC)
        write(project / "deps/demolib/src/demolib.erl", LIB)
        binary = project / "demo"
        subprocess.run([nera, "build", "--src", project / "src", "--deps-dir", project / "deps",
                        "-e", "demo_main:start", "-o", binary], cwd=project, check=True, timeout=300)
        result = subprocess.run([binary], cwd=project, capture_output=True, text=True, timeout=60)
        assert result.returncode == 0 and result.stdout == "app specs ok\n", result
        print("app specs: ensure_all_started with built-in specs ok")


if __name__ == "__main__":
    main()

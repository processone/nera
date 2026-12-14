#!/usr/bin/env python3
"""Exercise the compiled timeout branch with a reply admitted at cleanup."""

import argparse
import os
from pathlib import Path
import shutil
import subprocess
import tempfile


ROOT = Path(__file__).resolve().parents[1]
INJECTION = '''    if let Some(server) = (*(*ctx).otp_ptr).monitors_outgoing.get(&ref_id).copied()
        .filter(|monitor| monitor.alias)
    {
        let atoms = global_atom_table();
        let reply = with_ctx_heap(ctx, |heap| {
            let tag = heap.alloc_cons(ErlTerm::atom(atoms.intern("alias")), ErlTerm(ref_term));
            heap.alloc_tuple(&[tag, ErlTerm::atom(atoms.intern("admitted_reply"))])
        });
        let mut sender = ProcessContext::new(server.pid);
        sender.runtime = (*ctx).runtime;
        nera_rt_send_message(&mut sender, ref_term, reply.0);
    }
'''
FIXTURE = '''-module(timed_call_poll).
-export([main/0, init/1, handle_call/3]).

main() ->
    {ok, Server} = gen_server:start(?MODULE, [], []),
    Result = (catch gen_server:call(Server, held, 0)),
    exit(Server, kill),
    case Result of
        admitted_reply -> io:format("compiled timeout poll received an admitted reply~n");
        {'EXIT', {timeout, {gen_server, call, [Server, held, 0]}}} ->
            io:format("compiled timeout poll lost an admitted reply~n"),
            error(lost_admitted_reply)
    end.

init(State) -> {ok, State}.
handle_call(held, _From, State) -> {noreply, State}.
'''


def replace_once(source, old, new):
    if source.count(old) != 1:
        raise ValueError(f"Expected a unique interleaving point: {old.strip()}")
    return source.replace(old, new, 1)


def verify(compiler, parent):
    with tempfile.TemporaryDirectory(prefix="nera-timed-call-", dir=parent) as tmp:
        work = Path(tmp)
        for name in ("Cargo.toml", "Cargo.lock", "rust-toolchain.toml"):
            shutil.copy2(ROOT / name, work / name)
        shutil.copytree(ROOT / "crates", work / "crates")
        process = work / "crates/nera-runtime/src/ffi/process.rs"
        needle = "    let removed = remove_monitor(ctx, ref_id);\n"
        # The server never replies. At the exact demonitor boundary in a disposable
        # runtime, admit a tagged reply through the real send path as that server.
        # The caller is executing, so the fragment stays in its inbox.
        process.write_text(replace_once(process.read_text(), needle, INJECTION + needle))
        target = work / "target"
        subprocess.run([
            "cargo", "build", "--release", "--locked", "-p", "nera-runtime",
            "--target-dir", str(target),
        ], cwd=work, check=True)
        runner = target / "release" / compiler.name
        shutil.copy2(compiler, runner)
        fixture = work / "timed_call_poll.erl"
        fixture.write_text(FIXTURE)
        stdlib = work / "gen_server.erl"
        source = (ROOT / "erlang/stdlib/gen_server.erl").read_text()
        stdlib.write_text(source)
        output = work / ("timed_call_poll.exe" if os.name == "nt" else "timed_call_poll")
        command = [
            str(runner), "build", str(fixture), str(stdlib),
            "--entry", "timed_call_poll:main", "-o", str(output),
        ]
        subprocess.run(command, cwd=work, check=True)
        for schedulers in (None, "1"):
            env = os.environ.copy()
            env.pop("NERA_SCHEDULERS", None)
            if schedulers:
                env["NERA_SCHEDULERS"] = schedulers
            run = subprocess.run([output], cwd=work, env=env, text=True, capture_output=True, timeout=10)
            if run.returncode or run.stdout.strip() != "compiled timeout poll received an admitted reply":
                raise RuntimeError(f"{schedulers or 'default'} schedulers: {run.stdout}{run.stderr}")
            print(f"{schedulers or 'default'} schedulers: {run.stdout.strip()}", flush=True)

        # Keep inbox exposure intact but disconnect the final compiled receive.
        stdlib.write_text(replace_once(source, '''                receive
                    {Tag, Reply} -> Reply
                after 0 ->
                    exit({timeout, {?MODULE, call, Args}})
                end''', '''                exit({timeout, {?MODULE, call, Args}})'''))
        subprocess.run(command, cwd=work, check=True)
        run = subprocess.run([output], cwd=work, text=True, capture_output=True, timeout=10)
        if run.returncode == 0 or run.stdout.strip() != "compiled timeout poll lost an admitted reply":
            raise RuntimeError(f"Disconnected poll did not fail as expected: {run.stdout}{run.stderr}")
        print(run.stdout.strip() + " (expected broken control)", flush=True)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--compiler", type=Path, default=ROOT / "target/release/nera")
    parser.add_argument("--temp-parent", type=Path)
    args = parser.parse_args()
    verify(args.compiler.resolve(strict=True), args.temp_parent)

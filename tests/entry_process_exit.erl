%% EXPECT: entry_process_exit_ok
%% EXPECT_STDERR_COUNT: 0 Error in process
%% NERA-415: only an uncaught non-normal exit/1 in the entry process
%% should report and fail the executable. The native harness runs each exit entry directly.
-module(entry_process_exit).
-export([test/0, crash/0, atom_exit/0, normal_exit/0]).

test() ->
    caught = try crash() catch exit:_ -> caught end,
    {Pid, Ref} = spawn_monitor(fun crash/0),
    receive {'DOWN', Ref, process, Pid, _} -> ok
    after 5000 -> error(child_exit_timeout)
    end,
    io:format("entry_process_exit_ok~n"),
    ok.

crash() -> exit({boom, here}).
atom_exit() -> exit(boom).
normal_exit() -> exit(normal).

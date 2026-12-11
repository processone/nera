%% EXPECT: entry_process_exit_ok
%% EXPECT_STDERR_COUNT: 0 Error in process
%% NERA-415: only an uncaught non-normal exit/1 in the entry process
%% should report and fail the executable. The native harness runs crash/0 and normal_exit/0 directly.
-module(entry_process_exit).
-export([test/0, crash/0, normal_exit/0]).

test() ->
    caught = try crash() catch exit:_ -> caught end,
    {Pid, Ref} = spawn_monitor(fun crash/0),
    receive {'DOWN', Ref, process, Pid, _} -> ok
    after 5000 -> error(child_exit_timeout)
    end,
    io:format("entry_process_exit_ok~n"),
    ok.

crash() -> exit({boom, here}).
normal_exit() -> exit(normal).

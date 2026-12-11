%% EXPECT: monitor_noproc_ok
-module(monitor_noproc).
-export([test/0]).

test() ->
    {Pid, Witness} = spawn_monitor(fun() -> ok end),
    %% The late monitor must be installed after the child has exited.
    receive
        {'DOWN', Witness, process, Pid, normal} -> ok
    after 5000 -> error(child_exit_timeout)
    end,
    Ref = monitor(process, Pid),
    receive
        {'DOWN', Ref, process, Pid, noproc} ->
            io:format("monitor_noproc_ok~n"),
            ok;
        {'DOWN', Ref, process, Pid, Reason} ->
            error({unexpected_down_reason, Reason})
    after 5000 -> error(late_monitor_timeout)
    end.

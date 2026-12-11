%% EXPECT: monitor_basic_ok
-module(monitor_basic).
-export([test/0]).

%% Register the monitor while the target is live; a late monitor reports noproc.
test() ->
    Pid = spawn(fun() -> receive stop -> exit(reason123) end end),
    Ref = monitor(process, Pid),
    Pid ! stop,
    receive
        {'DOWN', Ref, process, Pid, reason123} ->
            io:format("monitor_basic_ok~n"),
            ok;
        {'DOWN', Ref, process, Pid, Reason} ->
            error({unexpected_down_reason, Reason})
    after 1000 ->
        error(down_timeout)
    end.

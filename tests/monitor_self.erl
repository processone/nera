-module(monitor_self).
-export([test/0]).

%% EXPECT: monitor_self_ok

%% Like BEAM, self-monitoring returns fresh refs without installing a monitor.
test() ->
    Pid = self(),
    First = monitor(process, self()),
    Second = monitor(process, self()),
    true = is_reference(First),
    true = is_reference(Second),
    true = First =/= Second,
    {monitors, []} = process_info(Pid, monitors),
    {monitored_by, []} = process_info(Pid, monitored_by),
    false = demonitor(First, [info]),
    receive
        {'DOWN', Ref, process, Pid, Reason} when Ref =:= First; Ref =:= Second ->
            error({unexpected_down, Reason})
    after
        0 -> ok
    end,
    io:format("monitor_self_ok~n").

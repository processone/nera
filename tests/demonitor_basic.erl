%% EXPECT: demonitor_basic_ok
-module(demonitor_basic).
-export([test/0]).

test() ->
    {Pid, Witness} = spawn_monitor(fun() -> receive stop -> exit(boom) end end),
    Ref = monitor(process, Pid),
    true = demonitor(Ref),
    %% The witness may arrive first, so check that only its monitor is still active.
    {monitors, [{process, Pid}]} = process_info(self(), monitors),
    Pid ! stop,
    receive
        {'DOWN', Witness, process, Pid, boom} -> ok
    after 5000 -> error(child_exit_timeout)
    end,
    receive
        {'DOWN', Ref, process, Pid, Reason} -> error({unexpected_down, Reason})
    after 0 ->
        io:format("demonitor_basic_ok~n"),
        ok
    end.

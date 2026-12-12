-module(monitor_registered_name).
-export([test/0]).

%% EXPECT: monitor_registered_name_ok

%% OTP monitor/2 binds a local name to its current process, but reports the name in DOWN.
test() ->
    Name = monitor_named_worker,
    Object = {Name, node()},
    undefined = whereis(Name),
    expect_down(erlang:monitor(process, Name), Object, noproc),
    expect_down(erlang:monitor(process, Object), Object, noproc),

    Worker = spawn(fun() -> receive stop -> exit(worker_stopped) end end),
    true = register(Name, Worker),
    ByName = erlang:monitor(process, Name),
    ByTuple = erlang:monitor(process, Object),
    Canceled = erlang:monitor(process, Name),
    true = ByName =/= ByTuple,
    true = unregister(Name),
    Caller = self(),
    true = register(Name, Caller),
    true = erlang:demonitor(Canceled, [info]),
    {monitors, [{process, Object}, {process, Object}]} = process_info(Caller, monitors),
    {monitored_by, [Caller, Caller]} = process_info(Worker, monitored_by),

    SelfRef = erlang:monitor(process, Name),
    SelfTupleRef = erlang:monitor(process, Object),
    true = is_reference(SelfRef),
    true = is_reference(SelfTupleRef),
    false = erlang:demonitor(SelfRef, [info]),
    false = erlang:demonitor(SelfTupleRef, [info]),
    receive
        {'DOWN', Ref, Type, DownObject, Reason} when Ref =:= SelfRef; Ref =:= SelfTupleRef ->
            error({unexpected_self_down, Type, DownObject, Reason})
    after
        0 -> ok
    end,
    Worker ! stop,
    expect_down(ByName, Object, worker_stopped),
    expect_down(ByTuple, Object, worker_stopped),
    true = unregister(Name),
    io:format("monitor_registered_name_ok~n").

expect_down(Ref, Object, Reason) ->
    true = is_reference(Ref),
    Timeout = case Reason of noproc -> 0; _ -> 2000 end,
    receive
        {'DOWN', Ref, process, Object, Reason} ->
            io:format("DOWN ~p: ~p~n", [Object, Reason]);
        {'DOWN', Ref, Type, OtherObject, OtherReason} ->
            error({unexpected_down, Type, OtherObject, OtherReason})
    after
        Timeout -> error({missing_down, Object, Reason})
    end.

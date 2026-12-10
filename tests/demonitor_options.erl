-module(demonitor_options).
-export([test/0]).

%% EXPECT: demonitor_options_ok

%% demonitor/2 must match OTP for queued DOWN messages and info results.
test() ->
    Flush = flush_queued_down(),
    Info = info_reports_removal(),
    Combined = flush_with_info(),
    Invalid = invalid_options_keep_monitor(),
    io:format("flush=~p info=~p combined=~p bad_options=~p~n",
              [Flush, Info, Combined, Invalid]),
    {true, false, true} = Flush,
    {true, false, false, true} = Info,
    {false, {messages, []}} = Combined,
    {badarg, true} = Invalid,
    io:format("demonitor_options_ok~n"),
    ok.

flush_queued_down() ->
    self() ! before_down,
    {Pid, Ref} = spawn_monitor(fun() -> ok end),
    Down = {'DOWN', Ref, process, Pid, normal},
    await_down(Down),
    {OtherPid, OtherRef} = spawn_monitor(fun() -> ok end),
    OtherDown = {'DOWN', OtherRef, process, OtherPid, normal},
    await_down(OtherDown),
    self() ! after_down,
    Result = erlang:demonitor(Ref, [flush]),
    OtherInfo = erlang:demonitor(OtherRef, [info]),
    Kept = process_info(self(), messages) =:= {messages, [before_down, OtherDown, after_down]},
    drain(),
    {Result, OtherInfo, Kept}.

info_reports_removal() ->
    {Pid, Witness} = spawn_monitor(fun() -> receive stop -> ok end end),
    Ref = monitor(process, Pid),
    Removed = erlang:demonitor(Ref, [info]),
    AlreadyRemoved = erlang:demonitor(Ref, [info]),
    NeverMonitored = erlang:demonitor(make_ref(), [info]),
    Pid ! stop,
    wait_for_exit(Pid, Witness),
    {Removed, AlreadyRemoved, NeverMonitored, erlang:demonitor(Ref, [])}.

flush_with_info() ->
    {Pid, Witness} = spawn_monitor(fun() -> ok end),
    wait_for_exit(Pid, Witness),
    Ref = monitor(process, Pid),
    await_down({'DOWN', Ref, process, Pid, noproc}),
    Result = erlang:demonitor(Ref, [info, flush]),
    Messages = process_info(self(), messages),
    drain(),
    {Result, Messages}.

invalid_options_keep_monitor() ->
    {Pid, Witness} = spawn_monitor(fun() -> receive stop -> ok end end),
    Ref = monitor(process, Pid),
    Error = try erlang:demonitor(Ref, [flush | invalid_tail]) of
        _ -> unexpected_success
    catch
        error:badarg -> badarg
    end,
    Kept = erlang:demonitor(Ref, [info]),
    Pid ! stop,
    wait_for_exit(Pid, Witness),
    {Error, Kept}.

wait_for_exit(Pid, Ref) ->
    receive
        {'DOWN', Ref, process, Pid, normal} -> ok
    after 5000 -> error({missing_exit, Ref})
    end.

await_down(Down) ->
    await_down(Down, erlang:monotonic_time(millisecond) + 5000).

await_down(Down, Deadline) ->
    {messages, Messages} = process_info(self(), messages),
    case lists:member(Down, Messages) of
        true -> ok;
        false ->
            case erlang:monotonic_time(millisecond) < Deadline of
                true -> receive after 1 -> await_down(Down, Deadline) end;
                false -> error({missing_queued_down, Down})
            end
    end.

drain() ->
    receive _ -> drain() after 0 -> ok end.

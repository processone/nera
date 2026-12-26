%% Runs work that cannot be interrupted, such as a system name lookup, so the
%% caller waits no longer than its budget. The work runs in a helper that only
%% returns a value, through an alias the caller revokes when it stops waiting:
%% a reply that arrives afterwards is dropped, the caller never waits for the
%% helper to be scheduled or to exit, and no handle can be left owned by a
%% process the caller cannot reach. Fun takes the absolute deadline in
%% milliseconds of erlang:monotonic_time, or infinity.
-module(nera_wait).
-export([within/2]).

within(Timeout, Fun) when Timeout =:= infinity; is_integer(Timeout), Timeout >= 0 ->
    Deadline = case Timeout of
        infinity -> infinity;
        _ -> erlang:monotonic_time(millisecond) + Timeout
    end,
    Helper = spawn(fun() ->
        receive {alias, Alias} ->
            Alias ! {Alias, try {ok, Fun(Deadline)} catch Class:Reason -> {raised, Class, Reason} end}
        end
    end),
    Alias = erlang:monitor(process, Helper, [{alias, demonitor}]),
    Helper ! {alias, Alias},
    receive
        {Alias, {ok, Result}} ->
            demonitor(Alias, [flush]),
            finish(Deadline, Result);
        {Alias, {raised, Class, Reason}} ->
            demonitor(Alias, [flush]),
            erlang:raise(Class, Reason, []);
        {'DOWN', Alias, process, Helper, Reason} ->
            erlang:error({helper_down, Reason})
    after wait_ms(Deadline) ->
        demonitor(Alias, [flush]),
        exit(Helper, kill),
        {error, timeout}
    end;
within(_Timeout, _Fun) ->
    erlang:error(badarg).

wait_ms(infinity) -> infinity;
wait_ms(Deadline) -> max(0, Deadline - erlang:monotonic_time(millisecond)).

%% A result that lands after the deadline is not delivered as success.
finish(infinity, Result) -> Result;
finish(Deadline, Result) ->
    case erlang:monotonic_time(millisecond) >= Deadline of
        true -> {error, timeout};
        false -> Result
    end.

%% Runs work that cannot be interrupted, such as a system name lookup, so the
%% caller waits no longer than its budget. The work runs in a helper that only
%% returns a value, through an alias the caller revokes when it stops waiting:
%% a reply that arrives afterwards is dropped, the caller never waits for the
%% helper to be scheduled or to exit, and no handle can be left owned by a
%% process the caller cannot reach. Fun takes the absolute deadline in
%% milliseconds of erlang:monotonic_time, or infinity.
-module(nera_wait).
-export([within/2, discard/1]).

within(Timeout, Fun) when Timeout =:= infinity; is_integer(Timeout), Timeout >= 0 ->
    Deadline = case Timeout of
        infinity -> infinity;
        _ -> erlang:monotonic_time(millisecond) + Timeout
    end,
    Parent = self(),
    %% The helper watches the caller from the start, so a caller that exits
    %% before handing over its reply address does not strand it; the wait for
    %% that address is also bounded by the deadline.
    Helper = spawn(fun() ->
        Caller = erlang:monitor(process, Parent),
        receive
            {alias, Alias} ->
                erlang:demonitor(Caller, [flush]),
                Alias ! {Alias, try {ok, Fun(Deadline)} catch Class:Reason -> {raised, Class, Reason} end};
            {'DOWN', Caller, process, Parent, _} -> ok
        after wait_ms(Deadline) -> ok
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
            case expired(Deadline) of
                true -> {error, timeout};
                false -> erlang:raise(Class, Reason, [])
            end;
        {'DOWN', Alias, process, Helper, Reason} ->
            case expired(Deadline) of
                true -> {error, timeout};
                false -> erlang:error({helper_down, Reason})
            end
    after wait_ms(Deadline) ->
        demonitor(Alias, [flush]),
        exit(Helper, kill),
        discard(Alias),
        {error, timeout}
    end;
within(_Timeout, _Fun) ->
    erlang:error(badarg).

%% Drops the replies tagged Tag that were admitted before the caller revoked
%% its alias. Admitted replies wait in the process inbox, which a zero-wait
%% receive does not look at until they are exposed (22 of 25 timeouts missed
%% one in a probe); mail with any other shape is left alone.
discard(Tag) ->
    nera_internal:expose_call_replies(),
    receive {Tag, _} -> discard(Tag) after 0 -> ok end.

wait_ms(infinity) -> infinity;
wait_ms(Deadline) -> max(0, Deadline - erlang:monotonic_time(millisecond)).

%% A result that lands after the deadline is not delivered as success.
finish(Deadline, Result) ->
    case expired(Deadline) of
        true -> {error, timeout};
        false -> Result
    end.

expired(infinity) -> false;
expired(Deadline) -> erlang:monotonic_time(millisecond) >= Deadline.

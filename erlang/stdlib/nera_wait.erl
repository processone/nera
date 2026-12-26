%% Runs work that cannot be interrupted, such as a system name lookup, so the
%% caller waits no longer than its budget. The work runs in a helper that only
%% returns a value; abandoning it at the deadline loses that value and nothing
%% else, so no handle can be left owned by a process the caller cannot reach.
-module(nera_wait).
-export([within/2]).

within(infinity, Fun) ->
    Fun();
within(Timeout, Fun) when is_integer(Timeout), Timeout >= 0 ->
    Parent = self(),
    Ref = make_ref(),
    {Helper, Monitor} = spawn_monitor(fun() ->
        Parent ! {Ref, try {ok, Fun()} catch Class:Reason -> {raised, Class, Reason} end}
    end),
    receive
        {Ref, {ok, Result}} ->
            demonitor(Monitor, [flush]),
            Result;
        {Ref, {raised, Class, Reason}} ->
            demonitor(Monitor, [flush]),
            erlang:raise(Class, Reason, [])
    after Timeout ->
        exit(Helper, kill),
        receive {'DOWN', Monitor, process, Helper, _} -> ok end,
        receive {Ref, _} -> ok after 0 -> ok end,
        {error, timeout}
    end;
within(_Timeout, _Fun) ->
    erlang:error(badarg).

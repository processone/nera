%% Local-node synchronous calls; distributed RPC is not supported.
-module(erpc).
-export([call/2, call/3]).

call(Node, Fun) -> call(Node, Fun, infinity).

call(Node, Fun, Options) when is_atom(Node), is_function(Fun, 0) ->
    {T, AlwaysSpawn} = options(Options),
    case Node =:= node() of
        false -> erlang:error({erpc, noconnection});
        true when T =:= infinity, AlwaysSpawn =:= false -> result(execute(Fun));
        true -> spawned_call(Fun, T)
    end;
call(_, _, _) -> erlang:error({erpc, badarg}).

options(Options) when is_map(Options) ->
    Timeout = timeout_value(maps:get(timeout, Options, infinity)),
    case maps:get(always_spawn, Options, false) of
        true -> {Timeout, true};
        false -> {Timeout, false};
        _ -> erlang:error({erpc, badarg})
    end;
options(Timeout) -> {timeout_value(Timeout), false}.

timeout_value(infinity) -> infinity;
timeout_value(T) when is_integer(T), T >= 0, T =< 4294967295 -> T;
timeout_value({abs, T}) when is_integer(T) ->
    Remaining = T - erlang:monotonic_time(millisecond),
    if Remaining < 0 -> 0;
       Remaining =< 4294967295 -> Remaining;
       true -> erlang:error({erpc, badarg})
    end;
timeout_value(_) -> erlang:error({erpc, badarg}).

spawned_call(Fun, Timeout) ->
    Tag = make_ref(),
    {Pid, Monitor} = spawn_monitor(fun() -> exit({Tag, execute(Fun)}) end),
    receive
        {'DOWN', Monitor, process, Pid, {Tag, Reply}} -> result(Reply);
        {'DOWN', Monitor, process, Pid, Reason} -> exit({signal, Reason})
    after Timeout ->
        case erlang:demonitor(Monitor, [info]) of
            true -> erlang:error({erpc, timeout});
            false ->
                receive
                    {'DOWN', Monitor, process, Pid, {Tag, Reply}} -> result(Reply);
                    {'DOWN', Monitor, process, Pid, Reason} -> exit({signal, Reason})
                end
        end
    end.

execute(Fun) ->
    try Fun() of
        Value -> {return, Value}
    catch
        throw:Reason -> {throw, Reason};
        exit:Reason -> {exit, Reason};
        error:Reason:Stack -> {error, Reason, trim_stack(Stack)}
    end.

trim_stack([{erpc, _, _, _} | _]) -> [];
trim_stack([Frame | Rest]) -> [Frame | trim_stack(Rest)];
trim_stack([]) -> [].

result({return, Value}) -> Value;
result({throw, Reason}) -> throw(Reason);
result({exit, Reason}) -> exit({exception, Reason});
result({error, Reason, Stack}) -> erlang:error({exception, Reason, Stack}).

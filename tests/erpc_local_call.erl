%% Ranch shutdown requires a local erpc call in a separate process.
%% EXPECT: erpc_local_call_ok
-module(erpc_local_call).
-export([test/0, fail/0]).

test() ->
    Caller = self(),
    Caller = erpc:call(node(), fun() -> self() end),
    Caller = erpc:call(node(), fun() -> self() end, infinity),
    Worker = erpc:call(node(), fun() -> self() end, 1000),
    true = is_pid(Worker),
    false = Worker =:= Caller,
    Spawned = erpc:call(node(), fun() -> self() end, #{always_spawn => true}),
    false = Spawned =:= Caller,
    ok = erpc:call(node(), fun() -> ok end, #{timeout => 1000}),
    ok = erpc:call(node(), fun() -> ok end, {abs, erlang:monotonic_time(millisecond) + 1000}),
    thrown = (catch erpc:call(node(), fun() -> throw(thrown) end, 1000)),
    {'EXIT', {exception, stopped}} = (catch erpc:call(node(), fun() -> exit(stopped) end, 1000)),
    {exception, broken, [_ | _]} = try erpc:call(node(), fun fail/0, 1000)
        catch error:Reason -> Reason end,
    {erpc, badarg} = try erpc:call(node(), not_a_fun, 1000)
        catch error:BadFun -> BadFun end,
    {erpc, badarg} = try erpc:call(node(), fun() -> ok end, -1)
        catch error:BadTimeout -> BadTimeout end,
    {erpc, badarg} = try erpc:call(node(), fun() -> ok end, #{always_spawn => invalid})
        catch error:BadOption -> BadOption end,
    {erpc, noconnection} = try erpc:call('missing@localhost', fun() -> ok end, 1000)
        catch error:NoConnection -> NoConnection end,
    {erpc, timeout} = try erpc:call(node(), fun() ->
        Caller ! {worker, self()},
        receive continue -> Caller ! completed end
    end, 50) catch error:Timeout -> Timeout end,
    receive {worker, Waiting} ->
        WaitingMonitor = erlang:monitor(process, Waiting),
        Waiting ! continue,
        receive completed -> ok after 1000 -> erlang:error(worker_stopped) end,
        receive {'DOWN', WaitingMonitor, process, Waiting, _} -> ok end
    end,
    receive {'DOWN', _, process, _, _} -> erlang:error(late_down) after 0 -> ok end,
    {Client, ClientMonitor} = spawn_monitor(fun() ->
        erpc:call(node(), fun() ->
            Caller ! {protected_worker, self()},
            receive continue -> Caller ! survived end
        end, 1000)
    end),
    receive {protected_worker, Protected} ->
        exit(Client, kill),
        receive {'DOWN', ClientMonitor, process, Client, killed} -> ok end,
        Protected ! continue
    end,
    receive survived -> ok after 1000 -> erlang:error(worker_died_with_caller) end,
    io:format("erpc_local_call_ok~n"),
    ok.

fail() -> erlang:error(broken).

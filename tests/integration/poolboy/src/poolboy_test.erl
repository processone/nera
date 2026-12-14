%% Poolboy compatibility: the approved lifecycle and monitor-table contract.
-module(poolboy_test).
-export([test/0]).

test() ->
    start_checkin_and_overflow(),
    recover_after_borrower_and_worker_exit(),
    io:format("poolboy lifecycle: all tests passed~n"),
    ok.

start_checkin_and_overflow() ->
    Pool = start_pool(2, 1),
    {ready, 2, 0, 0} = poolboy:status(my_pool),
    io:format("pool started: registered pool with two available workers~n"),

    Worker = poolboy:checkout(my_pool),
    pong = gen_server:call(Worker, ping),
    ok = poolboy:checkin(my_pool, Worker),
    Worker = poolboy:checkout(my_pool),
    ok = poolboy:checkin(my_pool, Worker),
    hello = poolboy:transaction(my_pool, fun(W) -> gen_server:call(W, {echo, hello}) end),
    io:format("checkout/checkin: same worker reused; transaction replied~n"),

    W1 = poolboy:checkout(my_pool),
    W2 = poolboy:checkout(my_pool),
    {overflow, 0, 0, 2} = poolboy:status(Pool),
    W3 = poolboy:checkout(my_pool, true, 2000),
    pong = gen_server:call(W1, ping),
    pong = gen_server:call(W2, ping),
    pong = gen_server:call(W3, ping),
    {full, 0, 1, 3} = poolboy:status(Pool),
    full = poolboy:checkout(Pool, false, 2000),
    check_tracking(Pool, [W1, W2, W3]),
    io:format("capacity: two base workers and one overflow; nonblocking checkout returned full~n"),

    OverflowRef = monitor(process, W3),
    ok = poolboy:checkin(Pool, W3),
    down(OverflowRef, W3, shutdown),
    {overflow, 0, 0, 2} = poolboy:status(Pool),
    check_tracking(Pool, [W1, W2]),
    io:format("overflow retirement: worker exited and supervisor removed its PID~n"),

    %% Leave an overflow and both base workers checked out when the pool stops.
    W4 = poolboy:checkout(Pool, false, 2000),
    true = is_pid(W4),
    true = W4 =/= W3,
    stop_pool(Pool, [W1, W2, W4]),
    io:format("shutdown: pool and three checked-out workers exited; name cleared~n").

recover_after_borrower_and_worker_exit() ->
    Pool = start_pool(1, 0),
    Parent = self(),
    {Borrower, BorrowerRef} = spawn_monitor(fun() ->
        Parent ! {borrowed, self(), poolboy:checkout(Pool)},
        receive release -> ok end
    end),
    Worker = receive
        {borrowed, Borrower, Pid} -> Pid
    after 2000 -> error(borrower_checkout_timeout)
    end,
    full = poolboy:checkout(Pool, false, 2000),
    Borrower ! release,
    down(BorrowerRef, Borrower, normal),
    Worker = poolboy:checkout(Pool, true, 2000),
    pong = gen_server:call(Worker, ping),
    io:format("borrower exit: the same worker became available again~n"),

    Ref = monitor(process, Worker),
    true = exit(Worker, kill),
    down(Ref, Worker, killed),
    Replacement = poolboy:checkout(Pool, true, 2000),
    true = Replacement =/= Worker,
    pong = gen_server:call(Replacement, ping),
    io:format("worker death: checkout returned a live replacement~n"),
    stop_pool(Pool, [Replacement]).

start_pool(Size, Overflow) ->
    PoolArgs = [{name, {local, my_pool}}, {worker_module, poolboy_probe_worker},
                {size, Size}, {max_overflow, Overflow}],
    {ok, Pool} = poolboy:start_link(PoolArgs, []),
    Pool = whereis(my_pool),
    Pool.

check_tracking(Pool, Pids) ->
    Expected = lists:sort(Pids),
    Children = gen_server:call(Pool, get_all_workers),
    Expected = lists:sort([Pid || {undefined, Pid, worker, [poolboy_probe_worker]} <- Children]),
    true = length(Pids) =:= length(Children),
    Monitors = gen_server:call(Pool, get_all_monitors),
    Expected = lists:sort([Pid || {Pid, Ref} <- Monitors, is_reference(Ref)]),
    true = length(Pids) =:= length(Monitors),
    ok.

stop_pool(Pool, Workers) ->
    Ref = monitor(process, Pool),
    WorkerRefs = [{monitor(process, Worker), Worker} || Worker <- Workers],
    ok = poolboy:stop(Pool),
    down(Ref, Pool, normal),
    lists:foreach(fun({MRef, Worker}) -> down(MRef, Worker, shutdown) end, WorkerRefs),
    undefined = whereis(my_pool),
    ok.

down(Ref, Pid, Reason) ->
    receive
        {'DOWN', Ref, process, Pid, Actual} -> Reason = Actual, ok
    after 2000 -> error({exit_not_observed, Pid, Reason})
    end.

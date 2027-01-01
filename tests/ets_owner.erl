%% EXPECT: ets_owner_ok
%% ETS ownership regressions: exit signals are sent after table cleanup.
%% A call using the deleted table then raises badarg, as on OTP 29.
-module(ets_owner).
-export([test/0]).

test() ->
    ok = test_owner_is_self(),
    ok = test_table_deleted_on_owner_death(),
    ok = test_multiple_tables_cleaned_up(),
    ok = test_give_away_transfers_ownership(),
    ok = test_give_away_owner_death(),
    ok = test_linked_cascade_deletes_table(),
    ok = test_non_owner_death_no_effect(),
    ok = test_owner_death_concurrent_access(),
    io:format("ets_owner_ok~n"),
    ok.

test_owner_is_self() ->
    Tab = ets:new(owner_test_1, [set, public]),
    Self = self(),
    Self = ets:info(Tab, owner),
    true = ets:delete(Tab),
    ok.

test_table_deleted_on_owner_death() ->
    Parent = self(),
    {Owner, Monitor} = spawn_monitor(fun () ->
                Tab = ets:new(owner_test_2, [set, public, named_table]),
                true = ets:insert(Tab, {key, value}),
                Parent ! {table, Tab}
            end),
    Tab = receive
            {table, T} -> T
        end,
    normal = exit_reason(Owner, Monitor),
    undefined = ets:info(Tab, size),
    ok.

test_multiple_tables_cleaned_up() ->
    Parent = self(),
    {Owner, Monitor} = spawn_monitor(fun () ->
                T1 = ets:new(multi_1, [set, public]),
                T2 = ets:new(multi_2, [set, public]),
                T3 = ets:new(multi_3, [set, public]),
                true = ets:insert(T1, {a, 1}),
                true = ets:insert(T2, {b, 2}),
                true = ets:insert(T3, {c, 3}),
                Parent ! {tables, T1, T2, T3}
            end),
    {T1, T2, T3} = receive
            {tables, A, B, C} -> {A, B, C}
        end,
    normal = exit_reason(Owner, Monitor),
    undefined = ets:info(T1, size),
    undefined = ets:info(T2, size),
    undefined = ets:info(T3, size),
    ok.

test_give_away_transfers_ownership() ->
    Tab = ets:new(give_test_1, [set, public]),
    true = ets:insert(Tab, {key, value}),
    Parent = self(),
    {Child, Monitor} = spawn_monitor(fun () ->
                receive
                    check_owner -> Parent ! {owner_result, ets:info(Tab, owner)}
                end
            end),
    true = ets:give_away(Tab, Child, gift),
    Child ! check_owner,
    receive
        {owner_result, Child} -> ok
    end,
    normal = exit_reason(Child, Monitor),
    badarg = attempt(fun () -> ets:delete(Tab)
            end),
    ok.

test_give_away_owner_death() ->
    Parent = self(),
    {Owner, Monitor} = spawn_monitor(fun () ->
                Tab = ets:new(give_test_2, [set, public]),
                true = ets:insert(Tab, {hello, world}),
                true = ets:give_away(Tab, Parent, gift),
                Parent ! {gave_away, Tab}
            end),
    Tab = receive
            {gave_away, T} -> T
        end,
    normal = exit_reason(Owner, Monitor),
    [{hello, world}] = ets:lookup(Tab, hello),
    Parent = ets:info(Tab, owner),
    true = ets:delete(Tab),
    ok.

test_linked_cascade_deletes_table() ->
    Parent = self(),
    Crasher = spawn(fun () ->
                receive
                    crash -> exit(deliberate_crash)
                end
            end),
    {Owner, Monitor} = spawn_monitor(fun () ->
                link(Crasher),
                Tab = ets:new(cascade_test, [set, public]),
                true = ets:insert(Tab, {data, 42}),
                Parent ! {linked_table, Tab},
                receive
                    stop -> ok
                end
            end),
    Tab = receive
            {linked_table, T} -> T
        end,
    Crasher ! crash,
    deliberate_crash = exit_reason(Owner, Monitor),
    undefined = ets:info(Tab, size),
    ok.

test_non_owner_death_no_effect() ->
    Tab = ets:new(non_owner_test, [set, public]),
    true = ets:insert(Tab, {key, value}),
    {User, Monitor} = spawn_monitor(fun () ->
                [{key, value}] = ets:lookup(Tab, key),
                true = ets:insert(Tab, {extra, data})
            end),
    normal = exit_reason(User, Monitor),
    [{key, value}] = ets:lookup(Tab, key),
    [{extra, data}] = ets:lookup(Tab, extra),
    true = ets:delete(Tab),
    ok.

test_owner_death_concurrent_access() ->
    Parent = self(),
    {Owner, OwnerMonitor} = spawn_monitor(fun () ->
                Tab = ets:new(concurrent_death, [set, public]),
                true = ets:insert(Tab, [{I, I * 10} || I <- lists:seq(1, 100)]),
                Parent ! {table_ready, Tab},
                receive
                    die -> ok
                end
            end),
    Tab = receive
            {table_ready, T} -> T
        end,
    {Reader, ReaderMonitor} = spawn_monitor(fun () ->
                [{1, 10}] = ets:lookup(Tab, 1),
                Parent ! {reader_ready, self()},
                ok = concurrent_reader_loop(Tab, 200),
                receive
                    owner_down -> ok
                end,
                badarg = attempt(fun () -> ets:lookup(Tab, 1)
                        end)
            end),
    receive
        {reader_ready, Reader} -> ok
    end,
    Owner ! die,
    normal = exit_reason(Owner, OwnerMonitor),
    Reader ! owner_down,
    normal = exit_reason(Reader, ReaderMonitor),
    ok.

concurrent_reader_loop(_, 0) -> ok;
concurrent_reader_loop(Tab, N) ->
    Key = N rem 100 + 1,
    Value = Key * 10,
    case attempt(fun () -> ets:lookup(Tab, Key)
        end) of
        {returned, [{Key, Value}]} -> ok;
        badarg -> ok
    end,
    concurrent_reader_loop(Tab, N - 1).

exit_reason(Pid, Monitor) ->
    receive
        {'DOWN', Monitor, process, Pid, Reason} -> Reason
    end.

attempt(Fun) ->
    try
        {returned, Fun()}
    catch
        error:badarg -> badarg
    end.

%% EXPECT: ets_protection_ok
%% Regression: a process that did not own a private table could read it, and
%% one that did not own a protected table could write it; ets:info/1,2 did not
%% report the protection at all. OTP lets the owner do anything, lets other
%% processes read a protected table and read or write a public one, and
%% refuses everything else with badarg, leaving the table unchanged.
%% The expected results are OTP 29's; the module runs unchanged there
%% (erlc ets_protection.erl, then ets_protection:test()).
-module(ets_protection).
-export([test/0]).

-define(ROWS, [{a, 1}, {b, 2}]).

test() ->
    Cases = [{[private], private},
             {[protected], protected},
             {[public], public},
             {[], protected},
             {[public, private], private},
             {[private, public], public},
             %% protected, the default, does not undo an earlier choice.
             {[public, protected], public},
             {[private, protected], private}],
    lists:foreach(fun({Opts, Protection}) ->
        [ok = check(Named, Opts, Protection) || Named <- [false, true]]
    end, Cases),
    ok = give_away_moves_access(),
    ok = heir_gets_access(),
    ok = all_lists_private_tables(),
    io:format("ets_protection_ok~n"),
    ok.

%% Each read and write runs on a fresh ordered_set holding ?ROWS, once from
%% the owner and once from another process.
check(Named, Opts, Protection) ->
    T0 = fresh(Named, Opts),
    {ok, Protection} = elsewhere(fun() -> ets:info(T0, protection) end),
    {ok, {protection, Protection}} = elsewhere(fun() -> lists:keyfind(protection, 1, ets:info(T0)) end),
    {ok, 2} = elsewhere(fun() -> ets:info(T0, size) end),
    true = ets:delete(T0),
    lists:foreach(fun({Name, F, Result}) ->
        T = fresh(Named, Opts),
        {Name, Result} = {Name, attempt(fun() -> F(T) end)},
        Expected = case Protection of
            private -> {error, badarg};
            _ -> Result
        end,
        {Name, Expected} = {Name, elsewhere(fun() -> F(T) end)},
        true = ets:delete(T)
    end, reads()),
    lists:foreach(fun({Name, F, Result, After}) ->
        T1 = fresh(Named, Opts),
        OwnerResult = attempt(fun() -> F(T1) end),
        {Name, Result, After} = {Name, OwnerResult, contents(T1)},
        drop(T1),
        T2 = fresh(Named, Opts),
        Expected = case Protection of
            public -> {Result, After};
            _ -> {{error, badarg}, ?ROWS}
        end,
        OtherResult = elsewhere(fun() -> F(T2) end),
        {Name, Expected} = {Name, {OtherResult, contents(T2)}},
        drop(T2)
    end, writes()),
    ok.

reads() ->
    Select = [{{'$1', '_'}, [], ['$1']}],
    [{lookup, fun(T) -> ets:lookup(T, a) end, {ok, [{a, 1}]}},
     {lookup_element_3, fun(T) -> ets:lookup_element(T, a, 2) end, {ok, 1}},
     {lookup_element_4, fun(T) -> ets:lookup_element(T, z, 2, none) end, {ok, none}},
     {member, fun(T) -> ets:member(T, a) end, {ok, true}},
     {first, fun(T) -> ets:first(T) end, {ok, a}},
     {next, fun(T) -> ets:next(T, a) end, {ok, b}},
     {last, fun(T) -> ets:last(T) end, {ok, b}},
     {prev, fun(T) -> ets:prev(T, b) end, {ok, a}},
     {match, fun(T) -> ets:match(T, {'$1', '_'}) end, {ok, [[a], [b]]}},
     {match_object, fun(T) -> ets:match_object(T, {'_', 2}) end, {ok, [{b, 2}]}},
     {select, fun(T) -> ets:select(T, Select) end, {ok, [a, b]}},
     {select_guard, fun(T) -> ets:select(T, [{{'$1', '$2'}, [{'>', '$2', 1}], ['$1']}]) end, {ok, [b]}},
     {select_3, fun(T) -> element(1, ets:select(T, Select, 1)) end, {ok, [a]}},
     {select_count, fun(T) -> ets:select_count(T, [{'_', [], [true]}]) end, {ok, 2}},
     {tab2list, fun(T) -> ets:tab2list(T) end, {ok, ?ROWS}},
     {foldl, fun(T) -> ets:foldl(fun(O, A) -> [O | A] end, [], T) end, {ok, [{b, 2}, {a, 1}]}},
     {foldr, fun(T) -> ets:foldr(fun(O, A) -> [O | A] end, [], T) end, {ok, ?ROWS}},
     {safe_fixtable, fun(T) -> ets:safe_fixtable(T, true) end, {ok, true}}].

%% The calls marked "no change" succeed without changing anything, so only
%% the access check can refuse them.
writes() ->
    [{insert, fun(T) -> ets:insert(T, {c, 3}) end, {ok, true}, [{a, 1}, {b, 2}, {c, 3}]},
     {insert_new, fun(T) -> ets:insert_new(T, {c, 3}) end, {ok, true}, [{a, 1}, {b, 2}, {c, 3}]},
     {delete_2, fun(T) -> ets:delete(T, a) end, {ok, true}, [{b, 2}]},
     {delete_2_absent, fun(T) -> ets:delete(T, z) end, {ok, true}, ?ROWS},
     {delete_object, fun(T) -> ets:delete_object(T, {a, 1}) end, {ok, true}, [{b, 2}]},
     %% no change
     {delete_object_absent, fun(T) -> ets:delete_object(T, {z, 0}) end, {ok, true}, ?ROWS},
     {delete_all_objects, fun(T) -> ets:delete_all_objects(T) end, {ok, true}, []},
     {match_delete, fun(T) -> ets:match_delete(T, {a, '_'}) end, {ok, true}, [{b, 2}]},
     %% no change
     {match_delete_none, fun(T) -> ets:match_delete(T, {z, '_'}) end, {ok, true}, ?ROWS},
     {select_delete, fun(T) -> ets:select_delete(T, [{{a, '_'}, [], [true]}]) end, {ok, 1}, [{b, 2}]},
     %% no change; the guard takes the specification past the native engine
     {select_delete_guard_none,
      fun(T) -> ets:select_delete(T, [{{'$1', '_'}, [{'==', '$1', z}], [true]}]) end, {ok, 0}, ?ROWS},
     {take, fun(T) -> ets:take(T, a) end, {ok, [{a, 1}]}, [{b, 2}]},
     {take_absent, fun(T) -> ets:take(T, z) end, {ok, []}, ?ROWS},
     {update_counter_3, fun(T) -> ets:update_counter(T, b, 1) end, {ok, 3}, [{a, 1}, {b, 3}]},
     {update_counter_4, fun(T) -> ets:update_counter(T, c, 1, {c, 0}) end, {ok, 1}, [{a, 1}, {b, 2}, {c, 1}]},
     {update_element, fun(T) -> ets:update_element(T, b, {2, 9}) end, {ok, true}, [{a, 1}, {b, 9}]},
     {update_element_absent, fun(T) -> ets:update_element(T, z, {2, 9}) end, {ok, false}, ?ROWS},
     {delete_1, fun(T) -> ets:delete(T) end, {ok, true}, deleted}].

%% After give_away/3, the new owner has the owner's access to a private
%% table and the former owner has none.
give_away_moves_access() ->
    Self = self(),
    T = ets:new(protection_give_away, [private]),
    true = ets:insert(T, {a, 1}),
    Pid = spawn(fun() ->
        receive {'ETS-TRANSFER', T, Self, gift} -> ok end,
        Self ! {owner, ets:lookup(T, a), ets:insert(T, {b, 2})},
        receive stop -> ok end
    end),
    true = ets:give_away(T, Pid, gift),
    {owner, [{a, 1}], true} = receive {owner, _, _} = Reply -> Reply end,
    {error, badarg} = attempt(fun() -> ets:lookup(T, a) end),
    {error, badarg} = attempt(fun() -> ets:insert(T, {c, 3}) end),
    private = ets:info(T, protection),
    Pid ! stop,
    ok.

%% An heir that inherits a private table when its owner exits can use it.
heir_gets_access() ->
    Self = self(),
    Owner = spawn(fun() ->
        T = ets:new(protection_heir, [private, {heir, Self, inherited}]),
        true = ets:insert(T, {a, 1}),
        Self ! {table, T},
        receive stop -> ok end
    end),
    T = receive {table, Table} -> Table end,
    {error, badarg} = attempt(fun() -> ets:lookup(T, a) end),
    Owner ! stop,
    receive {'ETS-TRANSFER', T, Owner, inherited} -> ok end,
    [{a, 1}] = ets:lookup(T, a),
    true = ets:insert(T, {b, 2}),
    true = ets:delete(T),
    ok.

all_lists_private_tables() ->
    T = ets:new(protection_all, [private]),
    {ok, true} = elsewhere(fun() -> lists:member(T, ets:all()) end),
    true = ets:delete(T),
    ok.

fresh(Named, Opts) ->
    Extra = case Named of
        true -> [named_table];
        false -> []
    end,
    T = ets:new(ets_protection_table, [ordered_set | Extra ++ Opts]),
    true = ets:insert(T, ?ROWS),
    T.

contents(T) ->
    case ets:info(T, size) of
        undefined -> deleted;
        _ -> ets:tab2list(T)
    end.

drop(T) ->
    case ets:info(T, size) of
        undefined -> ok;
        _ -> true = ets:delete(T), ok
    end.

attempt(F) ->
    try {ok, F()} catch Class:Reason -> {Class, Reason} end.

%% attempt/1 in a process that owns no table.
elsewhere(F) ->
    Self = self(),
    Ref = make_ref(),
    spawn(fun() -> Self ! {Ref, attempt(F)} end),
    receive {Ref, Result} -> Result end.

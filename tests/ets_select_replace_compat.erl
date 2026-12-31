-module(ets_select_replace_compat).
-export([test/0]).

test() ->
    Table = ets:new(counters, [set, public]),
    true = ets:insert(Table, [{alpha, 1}, {beta, 5}]),
    Spec = [{{'$1', '$2'}, [{'>', '$2', 3}], [{{'$1', {'+', '$2', 1}}}]}],
    1 = ets:select_replace(Table, Spec),
    [{alpha, 1}] = ets:lookup(Table, alpha),
    [{beta, 6}] = ets:lookup(Table, beta),
    Invalid = [{{'$1', '$2'}, [], [{{changed, '$2'}}]}],
    badarg = try ets:select_replace(Table, Invalid) of _ -> unexpected catch error:badarg -> badarg end,
    true = ets:insert(Table, {counter, 0}),
    Increment = [{{counter, '$1'}, [], [{{counter, {'+', '$1', 1}}}]}],
    Parent = self(),
    [spawn(fun() -> repeat(Table, Increment, 100), Parent ! done end) || _ <- lists:seq(1, 4)],
    [receive done -> ok end || _ <- lists:seq(1, 4)],
    [{counter, 400}] = ets:lookup(Table, counter),
    true = ets:insert(Table, {error_case, hello}),
    ErrorSpec = [{{error_case, '$1'}, [], [{{error_case, {'+', '$1', 1}}}]}],
    1 = ets:select_replace(Table, ErrorSpec),
    [{error_case, 'EXIT'}] = ets:lookup(Table, error_case),
    true = ets:delete(Table),
    Ordered = ets:new(ordered, [ordered_set]),
    Key = {tenant, <<"north">>},
    true = ets:insert(Ordered, {Key, 4}),
    1 = ets:select_replace(Ordered, [{{'$1', '$2'}, [], [{{'$1', {'+', '$2', 1}}}]}]),
    [{Key, 5}] = ets:lookup(Ordered, Key),
    true = ets:delete(Ordered),
    Bag = ets:new(bag, [bag]),
    badarg = try ets:select_replace(Bag, []) of _ -> unexpected catch error:badarg -> badarg end,
    true = ets:delete(Bag),
    Duplicates = ets:new(duplicates, [duplicate_bag]),
    true = ets:insert(Duplicates, [{same, 1}, {same, 1}]),
    2 = ets:select_replace(Duplicates, [{{same, '$1'}, [], [{{same, {'+', '$1', 1}}}]}]),
    [{same, 2}, {same, 2}] = ets:lookup(Duplicates, same),
    true = ets:delete(Duplicates),
    ok.

repeat(_, _, 0) -> ok;
repeat(Table, Spec, N) ->
    1 = ets:select_replace(Table, Spec),
    repeat(Table, Spec, N - 1).

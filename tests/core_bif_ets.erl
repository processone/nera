%% EXPECT: core_bif_ets_ok
%% Regression for the ets calls added as Erlang over the table primitives
%% (NERA-719); expected values were checked against BEAM.
-module(core_bif_ets).
-export([test/0]).

test() ->
    S = ets:new(s, [set, public]),
    ets:insert(S, [{a, 1, x}, {b, 2, y}, {c, 3, x}]),
    3 = length(ets:foldl(fun(O, A) -> [O | A] end, [], S)),
    6 = ets:foldl(fun({_, N, _}, A) -> A + N end, 0, S),
    2 = ets:lookup_element(S, b, 2),
    {'EXIT', {badarg, _}} = (catch ets:lookup_element(S, zz, 2)),
    d = ets:lookup_element(S, zz, 2, d),
    [{a, 1, x}] = ets:match_object(S, {a, '_', '_'}),
    [{a, 1, x}, {c, 3, x}] = lists:sort(ets:match_object(S, {'_', '_', x})),
    [{b, 2, y}] = ets:match_object(S, {'$1', '$2', y}),
    true = ets:delete_object(S, {b, 9, y}),
    2 = ets:lookup_element(S, b, 2),
    true = ets:delete_object(S, {b, 2, y}),
    [] = ets:lookup(S, b),
    true = ets:match_delete(S, {'_', '_', x}),
    [] = ets:tab2list(S),
    true = ets:safe_fixtable(S, true),
    true = ets:safe_fixtable(S, false),
    7 = ets:update_counter(S, k, 7, {k, 0}),
    10 = ets:update_counter(S, k, 3, {k, 0}),
    [{k, 10}] = ets:take(S, k),
    [] = ets:take(S, k),

    B = ets:new(b, [bag, public]),
    ets:insert(B, [{k, 1}, {k, 2}, {j, 3}]),
    [1, 2] = lists:sort(ets:lookup_element(B, k, 2)),
    true = ets:delete_object(B, {k, 1}),
    [{k, 2}] = ets:lookup(B, k),
    true = ets:match_delete(B, {j, '_'}),
    [{k, 2}] = ets:tab2list(B),

    Q = ets:new(q, [set, public]),
    ets:insert(Q, [{I, I * I} || I <- lists:seq(1, 5)]),
    3 = ets:select_count(Q, [{{'$1', '$2'}, [{'>', '$2', 5}], [true]}]),
    {[_, _], C1} = ets:select(Q, [{{'$1', '_'}, [], ['$1']}], 2),
    {[_, _], C2} = ets:select(C1),
    {[_], '$end_of_table'} = ets:select(C2),
    '$end_of_table' = ets:select(Q, [{{9, '_'}, [], [true]}], 2),

    N = ets:new(named, [set, named_table, public]),
    named = N,
    true = ets:whereis(named) =/= undefined,
    undefined = ets:whereis(nosuchtable),
    true = lists:member(named, ets:all()),
    true = lists:member(S, ets:all()),
    io:format("core_bif_ets_ok~n").

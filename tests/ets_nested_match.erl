%% EXPECT: ets_nested_match ok
%% Ranch's ranch_server:init/1 matches nested tuple patterns with ets:match/2;
%% OTP accepts nested patterns and guards in match, select, select_delete and
%% match_delete on every table type.
-module(ets_nested_match).
-export([test/0]).

test() ->
    lists:foreach(fun check/1, [set, ordered_set, bag, duplicate_bag]),
    io:format("ets_nested_match ok~n"),
    ok.

fill(Type) ->
    T = ets:new(nested, [Type]),
    true = ets:insert(T, [{{conns_sup, ref1, sup1}, 10},
                          {{conns_sup, ref2, sup2}, 20},
                          {{acceptors_sup, ref1, sup3}, 30},
                          {plain, [1, 2, 3], #{k => v}}]),
    T.

check(Type) ->
    T = fill(Type),
    %% Nested tuples; bindings come in variable order.
    [[ref1, sup1, 10], [ref2, sup2, 20]] =
        lists:sort(ets:match(T, {{conns_sup, '$1', '$2'}, '$3'})),
    [[sup3]] = ets:match(T, {{acceptors_sup, '_', '$1'}, '_'}),
    [] = ets:match(T, {{missing, '$1', '$2'}, '$3'}),
    %% Lists and maps inside the head.
    [[[2, 3], v]] = ets:match(T, {plain, [1 | '$1'], #{k => '$2'}}),
    %% A variable repeated across nested positions must agree.
    [[ref1]] = ets:match(T, {{'_', '$1', sup1}, '_'}),
    [] = ets:match(T, {{'$1', '$1', '_'}, '_'}),

    %% Select with a nested head and a guard.
    [{ref2, 20}] = ets:select(T, [{{{conns_sup, '$1', '_'}, '$2'}, [{'>', '$2', 15}], [{{'$1', '$2'}}]}]),
    [30] = ets:select(T, [{{{'_', '_', '_'}, '$1'}, [{'>=', '$1', 25}], ['$1']}]),
    %% Several clauses; the first one that matches an object supplies its result.
    [a, b] = lists:sort(ets:select(T, [{{{conns_sup, ref1, '_'}, '_'}, [], [a]},
                                       {{{conns_sup, '_', '_'}, '_'}, [], [b]}])),

    %% A guard that mentions a variable the head leaves unbound is badarg.
    {'EXIT', {badarg, _}} = (catch ets:select(T, [{{{'_', '_', '_'}, '$1'}, [{'>', '$9', 1}], ['$1']}])),

    %% select_delete and match_delete with nested heads.
    1 = ets:select_delete(T, [{{{conns_sup, '_', '$1'}, '_'}, [{'=:=', '$1', sup2}], [true]}]),
    [] = ets:match(T, {{conns_sup, ref2, '_'}, '_'}),
    true = ets:match_delete(T, {{conns_sup, '_', '_'}, '_'}),
    [[acceptors_sup, ref1, sup3, 30]] = ets:match(T, {{'$1', '$2', '$3'}, '$4'}),
    true = ets:delete(T),
    ok.

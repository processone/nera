%% EXPECT: ets_poolboy_queries_ok
%% Poolboy compatibility: reference literals, bindings and monitor projections.
-module(ets_poolboy_queries).
-export([test/0]).

test() ->
    Table = ets:new(monitors, [private]),
    Worker = self(),
    Checkout = make_ref(),
    Monitor = make_ref(),
    Other = make_ref(),
    true = ets:insert(Table, {Worker, Checkout, Monitor}),
    [[Worker, Monitor]] = ets:match(Table, {'$1', Checkout, '$2'}),
    [[Worker]] = apply(ets, match, [Table, {'$1', '_', Monitor}]),
    [] = ets:match(Table, {'$1', Other, '$2'}),
    [[Monitor, Worker]] = ets:match(Table, {'$5', '_', '$2'}),
    [] = ets:match(Table, {'$1', '$2', '$2'}),

    Spec = [{{'$1', '_', '$2'}, [], [{{'$1', '$2'}}]}],
    [Pair] = ets:select(Table, Spec),
    [{Worker, Monitor}] = apply(ets, select, [Table, Spec]),
    Select = fun ets:select/2,
    [{Worker, Monitor}] = Select(Table, Spec ++ [{'_', [], [miss]}]),
    true = ets:delete(Table),
    %% The projected reference outlives the source table and caller GC.
    true = erlang:garbage_collect(),
    {Worker, Monitor} = Pair,
    try ets:select(Table, Spec) of
        _ -> error(expected_badarg)
    catch error:badarg -> ok end,
    io:format("ets_poolboy_queries_ok~n"),
    ok.

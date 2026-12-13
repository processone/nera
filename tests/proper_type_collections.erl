-module(proper_type_collections).
-export([test/0]).
%% EXPECT: proper_type_collections_ok

%% PropEr's type server uses exact-key dicts and sets for loaded types,
%% ordered lookups for built-ins, and zip callbacks for recursive generators.
test() ->
    0 = erl_anno:new(0),
    {12, 3} = erl_anno:new({12, 3}),
    ok = try erl_anno:new({12, 0}) of
        _ -> erlang:error(expected_badarg)
    catch error:badarg -> ok
    end,
    D = dict:from_list([{1, integer_tag}, {1.0, float_tag}]),
    true = dict:is_key(1, D),
    false = dict:is_key(2, D),
    integer_tag = dict:fetch(1, D),
    ok = try dict:fetch(2, D) of
        _ -> erlang:error(expected_badarg)
    catch error:badarg -> ok
    end,
    Filtered = dict:filter(fun(Key, _) -> is_float(Key) end, D),
    Mapped = dict:map(fun(Key, Value) -> {Key, Value} end, Filtered),
    [{1.0, {1.0, float_tag}}] = dict:to_list(Mapped),

    Shared = sets:intersection(sets:from_list([1, 1.0, other]), sets:from_list([1.0, missing])),
    [1.0] = sets:to_list(Shared),
    {ok, integer_tag} = orddict:find(1.0, [{1, integer_tag}, {other, skipped}]),
    error = orddict:find(2, [{1, integer_tag}, {other, skipped}]),
    Ordered = ordsets:from_list([other, 2, 1, 1.0, 2]),
    [1, 2, other] = Ordered,
    true = ordsets:is_element(1.0, Ordered),
    false = ordsets:is_element(3, Ordered),
    [1, 1.5, 2, other] = ordsets:add_element(1.5, Ordered),
    Ordered = ordsets:add_element(1.0, Ordered),
    [2, other] = ordsets:subtract(Ordered, [1.0, missing]),

    [{generate, 2}, {shrink, 8}] = lists:zipwith(fun(A, B) -> {A, B} end, [generate, shrink], [2, 8]),
    [{2, generate, 8}] = lists:zipwith3(fun(A, B, C) -> {A, B, C} end, [2], [generate], [8]),
    io:format("proper_type_collections_ok~n").

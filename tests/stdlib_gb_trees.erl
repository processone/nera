%% EXPECT: ok
%% gb_trees behaves as OTP 29's general balanced trees.
%% Expected values were recorded from Erlang/OTP 29 running the same expressions.
-module(stdlib_gb_trees).
-export([test/0]).

test() ->
    Bad = [{N, run(F), Expected} || {N, F, Expected} <- cases(), run(F) =/= Expected],
    case Bad of
        [] -> io:format("ok~n");
        _ -> io:format("mismatches: ~p~n", [Bad]), erlang:error(mismatch)
    end.

run(F) ->
    try {ok, F()} catch Class:Reason -> {error, tag(Class, Reason)} end.

%% Only the exception class and an atom reason are compared; other reasons collapse to their class.
tag(Class, Reason) when is_atom(Reason) -> {Class, Reason};
tag(Class, {Tag, _}) when is_atom(Tag) -> {Class, Tag};
tag(Class, _) -> Class.

cases() ->
    [{1, fun() -> gb_trees:to_list(gb_trees:empty()) end, {ok,[]}},
     {2, fun() -> gb_trees:is_empty(gb_trees:empty()) end, {ok,true}},
     {3, fun() -> gb_trees:is_empty(gb_trees:insert(a, 1, gb_trees:empty())) end, {ok,false}},
     {4, fun() -> gb_trees:size(gb_trees:from_orddict([{a,1},{b,2},{c,3}])) end, {ok,3}},
     {5, fun() -> gb_trees:to_list(gb_trees:from_orddict([{a,1},{b,2},{c,3}])) end, {ok,[{a,1},{b,2},{c,3}]}},
     {6, fun() -> gb_trees:lookup(b, gb_trees:from_orddict([{a,1},{b,2},{c,3}])) end, {ok,{value,2}}},
     {7, fun() -> gb_trees:lookup(z, gb_trees:from_orddict([{a,1}])) end, {ok,none}},
     {8, fun() -> gb_trees:get(b, gb_trees:from_orddict([{a,1},{b,2}])) end, {ok,2}},
     {9, fun() -> gb_trees:get(z, gb_trees:from_orddict([{a,1}])) end, {error,{error,function_clause}}},
     {10, fun() -> gb_trees:is_defined(a, gb_trees:from_orddict([{a,1}])) end, {ok,true}},
     {11, fun() -> gb_trees:is_defined(z, gb_trees:from_orddict([{a,1}])) end, {ok,false}},
     {12, fun() -> gb_trees:to_list(gb_trees:insert(b, 2, gb_trees:insert(a, 1, gb_trees:empty()))) end, {ok,[{a,1},{b,2}]}},
     {13, fun() -> gb_trees:insert(a, 2, gb_trees:insert(a, 1, gb_trees:empty())) end, {error,{error,key_exists}}},
     {14, fun() -> gb_trees:to_list(gb_trees:enter(a, 9, gb_trees:from_orddict([{a,1},{b,2}]))) end, {ok,[{a,9},{b,2}]}},
     {15, fun() -> gb_trees:to_list(gb_trees:enter(c, 3, gb_trees:from_orddict([{a,1},{b,2}]))) end, {ok,[{a,1},{b,2},{c,3}]}},
     {16, fun() -> gb_trees:to_list(gb_trees:update(a, 9, gb_trees:from_orddict([{a,1},{b,2}]))) end, {ok,[{a,9},{b,2}]}},
     {17, fun() -> gb_trees:update(z, 9, gb_trees:from_orddict([{a,1}])) end, {error,{error,function_clause}}},
     {18, fun() -> gb_trees:to_list(gb_trees:delete(a, gb_trees:from_orddict([{a,1},{b,2}]))) end, {ok,[{b,2}]}},
     {19, fun() -> gb_trees:delete(z, gb_trees:from_orddict([{a,1}])) end, {error,{error,function_clause}}},
     {20, fun() -> gb_trees:to_list(gb_trees:delete_any(z, gb_trees:from_orddict([{a,1}]))) end, {ok,[{a,1}]}},
     {21, fun() -> gb_trees:to_list(gb_trees:delete_any(a, gb_trees:from_orddict([{a,1}]))) end, {ok,[]}},
     {22, fun() -> gb_trees:smallest(gb_trees:from_orddict([{a,1},{b,2},{c,3}])) end, {ok,{a,1}}},
     {23, fun() -> gb_trees:largest(gb_trees:from_orddict([{a,1},{b,2},{c,3}])) end, {ok,{c,3}}},
     {24, fun() -> begin {K, V, T} = gb_trees:take_smallest(gb_trees:from_orddict([{a,1},{b,2}])), {K, V, gb_trees:to_list(T)} end end, {ok,{a,1,[{b,2}]}}},
     {25, fun() -> begin {K, V, T} = gb_trees:take_largest(gb_trees:from_orddict([{a,1},{b,2}])), {K, V, gb_trees:to_list(T)} end end, {ok,{b,2,[{a,1}]}}},
     {26, fun() -> gb_trees:keys(gb_trees:from_orddict([{a,1},{b,2}])) end, {ok,[a,b]}},
     {27, fun() -> gb_trees:values(gb_trees:from_orddict([{a,1},{b,2}])) end, {ok,[1,2]}},
     {28, fun() -> gb_trees:to_list(gb_trees:map(fun(K, V) -> {K, V * 10} end, gb_trees:from_orddict([{a,1},{b,2}]))) end, {ok,[{a,{a,10}},{b,{b,20}}]}},
     {29, fun() -> gb_trees:to_list(gb_trees:balance(lists:foldl(fun(K, T) -> gb_trees:insert(K, K, T) end, gb_trees:empty(), lists:seq(1, 50))))  =:= [{K, K} || K <- lists:seq(1, 50)] end, {ok,true}},
     {30, fun() -> begin I0 = gb_trees:iterator(gb_trees:from_orddict([{a,1},{b,2}])), {K1, V1, I1} = gb_trees:next(I0), {K2, V2, I2} = gb_trees:next(I1), {K1, V1, K2, V2, gb_trees:next(I2)} end end, {ok,{a,1,b,2,none}}},
     {31, fun() -> gb_trees:next(gb_trees:iterator(gb_trees:empty())) end, {ok,none}},
     {32, fun() -> begin T = lists:foldl(fun(K, A) -> gb_trees:enter(K, K * 2, A) end, gb_trees:empty(), [5,3,8,1,4,7,9,2,6,10]), {gb_trees:size(T), gb_trees:keys(T), gb_trees:lookup(7, T)} end end, {ok,{10,[1,2,3,4,5,6,7,8,9,10],{value,14}}}},
     {33, fun() -> begin T = lists:foldl(fun(K, A) -> gb_trees:insert(K, K, A) end, gb_trees:empty(), lists:seq(1, 1000)), T2 = lists:foldl(fun(K, A) -> gb_trees:delete(K, A) end, T, lists:seq(1, 1000, 2)), {gb_trees:size(T2), gb_trees:smallest(T2), gb_trees:largest(T2), length(gb_trees:keys(T2))} end end, {ok,{500,{2,2},{1000,1000},500}}},
     {34, fun() -> begin T = lists:foldl(fun(K, A) -> gb_trees:insert(K, K, A) end, gb_trees:empty(), lists:reverse(lists:seq(1, 200))), gb_trees:keys(T) =:= lists:seq(1, 200) end end, {ok,true}}
    ].

%% EXPECT: ok
%% gb_sets behaves as OTP 29's general balanced sets.
%% Expected values were recorded from Erlang/OTP 29 running the same expressions.
-module(stdlib_gb_sets).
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
    [{1, fun() -> gb_sets:to_list(gb_sets:new()) end, {ok,[]}},
     {2, fun() -> gb_sets:is_empty(gb_sets:new()) end, {ok,true}},
     {3, fun() -> gb_sets:size(gb_sets:from_list([3,1,2,3])) end, {ok,3}},
     {4, fun() -> gb_sets:to_list(gb_sets:from_list([3,1,2,3])) end, {ok,[1,2,3]}},
     {5, fun() -> gb_sets:to_list(gb_sets:from_ordset([1,2,3])) end, {ok,[1,2,3]}},
     {6, fun() -> gb_sets:to_list(gb_sets:singleton(a)) end, {ok,[a]}},
     {7, fun() -> gb_sets:is_element(2, gb_sets:from_list([1,2])) end, {ok,true}},
     {8, fun() -> gb_sets:is_member(5, gb_sets:from_list([1,2])) end, {ok,false}},
     {9, fun() -> gb_sets:to_list(gb_sets:add(0, gb_sets:from_list([1,2]))) end, {ok,[0,1,2]}},
     {10, fun() -> gb_sets:to_list(gb_sets:add(1, gb_sets:from_list([1,2]))) end, {ok,[1,2]}},
     {11, fun() -> gb_sets:to_list(gb_sets:add_element(5, gb_sets:from_list([1,2]))) end, {ok,[1,2,5]}},
     {12, fun() -> gb_sets:to_list(gb_sets:insert(5, gb_sets:from_list([1,2]))) end, {ok,[1,2,5]}},
     {13, fun() -> gb_sets:insert(1, gb_sets:from_list([1,2])) end, {error,{error,key_exists}}},
     {14, fun() -> gb_sets:to_list(gb_sets:delete(1, gb_sets:from_list([1,2]))) end, {ok,[2]}},
     {15, fun() -> gb_sets:delete(9, gb_sets:from_list([1,2])) end, {error,{error,function_clause}}},
     {16, fun() -> gb_sets:to_list(gb_sets:delete_any(9, gb_sets:from_list([1,2]))) end, {ok,[1,2]}},
     {17, fun() -> gb_sets:to_list(gb_sets:del_element(1, gb_sets:from_list([1,2]))) end, {ok,[2]}},
     {18, fun() -> gb_sets:to_list(gb_sets:union(gb_sets:from_list([1,3]), gb_sets:from_list([2,3]))) end, {ok,[1,2,3]}},
     {19, fun() -> gb_sets:to_list(gb_sets:union([gb_sets:from_list([1]), gb_sets:from_list([2]), gb_sets:from_list([1,3])])) end, {ok,[1,2,3]}},
     {20, fun() -> gb_sets:to_list(gb_sets:intersection(gb_sets:from_list([1,2,3]), gb_sets:from_list([2,3,4]))) end, {ok,[2,3]}},
     {21, fun() -> gb_sets:to_list(gb_sets:intersection([gb_sets:from_list([1,2,3]), gb_sets:from_list([2,3,4]), gb_sets:from_list([3])])) end, {ok,[3]}},
     {22, fun() -> gb_sets:to_list(gb_sets:difference(gb_sets:from_list([1,2,3]), gb_sets:from_list([2]))) end, {ok,[1,3]}},
     {23, fun() -> gb_sets:to_list(gb_sets:subtract(gb_sets:from_list([1,2,3]), gb_sets:from_list([2]))) end, {ok,[1,3]}},
     {24, fun() -> gb_sets:is_subset(gb_sets:from_list([1]), gb_sets:from_list([1,2])) end, {ok,true}},
     {25, fun() -> gb_sets:is_subset(gb_sets:from_list([3]), gb_sets:from_list([1,2])) end, {ok,false}},
     {26, fun() -> gb_sets:is_disjoint(gb_sets:from_list([1]), gb_sets:from_list([2])) end, {ok,true}},
     {27, fun() -> gb_sets:is_disjoint(gb_sets:from_list([1,2]), gb_sets:from_list([2])) end, {ok,false}},
     {28, fun() -> gb_sets:is_set(gb_sets:new()) end, {ok,true}},
     {29, fun() -> gb_sets:is_set(foo) end, {ok,false}},
     {30, fun() -> gb_sets:to_list(gb_sets:filter(fun(X) -> X > 1 end, gb_sets:from_list([1,2,3]))) end, {ok,[2,3]}},
     {31, fun() -> gb_sets:fold(fun(X, A) -> [X | A] end, [], gb_sets:from_list([1,2,3])) end, {ok,[3,2,1]}},
     {32, fun() -> gb_sets:smallest(gb_sets:from_list([5,3,9])) end, {ok,3}},
     {33, fun() -> gb_sets:largest(gb_sets:from_list([5,3,9])) end, {ok,9}},
     {34, fun() -> begin {E, S} = gb_sets:take_smallest(gb_sets:from_list([5,3,9])), {E, gb_sets:to_list(S)} end end, {ok,{3,[5,9]}}},
     {35, fun() -> begin {E, S} = gb_sets:take_largest(gb_sets:from_list([5,3,9])), {E, gb_sets:to_list(S)} end end, {ok,{9,[3,5]}}},
     {36, fun() -> gb_sets:to_list(gb_sets:balance(gb_sets:from_list(lists:seq(1, 20)))) =:= lists:seq(1, 20) end, {ok,true}},
     {37, fun() -> begin It = gb_sets:iterator(gb_sets:from_list([2,1])), {A, I1} = gb_sets:next(It), {B, I2} = gb_sets:next(I1), {A, B, gb_sets:next(I2)} end end, {ok,{1,2,none}}},
     {38, fun() -> begin It = gb_sets:iterator_from(2, gb_sets:from_list([1,2,3,4])), {A, I1} = gb_sets:next(It), {B, I2} = gb_sets:next(I1), {A, B, element(1, gb_sets:next(I2)), gb_sets:next(element(2, gb_sets:next(I2)))} end end, {ok,{2,3,4,none}}},
     {39, fun() -> gb_sets:smallest(gb_sets:new()) end, {error,{error,function_clause}}}
    ].

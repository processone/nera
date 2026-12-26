%% EXPECT: ok
%% sets filter, subtract, subset, union and intersection of many match OTP 29.
%% Expected values were recorded from Erlang/OTP 29 running the same expressions.
-module(stdlib_sets_more).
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
    [{1, fun() -> lists:sort(sets:to_list(sets:filter(fun(X) -> X > 1 end, sets:from_list([1,2,3])))) end, {ok,[2,3]}},
     {2, fun() -> lists:sort(sets:to_list(sets:intersection([sets:from_list([1,2,3]), sets:from_list([2,3,4]), sets:from_list([3,4,5])]))) end, {ok,[3]}},
     {3, fun() -> sets:is_disjoint(sets:from_list([1,2]), sets:from_list([3])) end, {ok,true}},
     {4, fun() -> sets:is_disjoint(sets:from_list([1,2]), sets:from_list([2])) end, {ok,false}},
     {5, fun() -> sets:is_set(sets:new()) end, {ok,true}},
     {6, fun() -> sets:is_set(foo) end, {ok,false}},
     {7, fun() -> sets:is_subset(sets:from_list([1]), sets:from_list([1,2])) end, {ok,true}},
     {8, fun() -> sets:is_subset(sets:from_list([3]), sets:from_list([1,2])) end, {ok,false}},
     {9, fun() -> sets:size(sets:new([{version, 2}])) end, {ok,0}},
     {10, fun() -> sets:size(sets:new([{version, 1}])) end, {ok,0}},
     {11, fun() -> lists:sort(sets:to_list(sets:subtract(sets:from_list([1,2,3]), sets:from_list([2])))) end, {ok,[1,3]}},
     {12, fun() -> lists:sort(sets:to_list(sets:union([sets:from_list([1]), sets:from_list([2]), sets:from_list([1,3])]))) end, {ok,[1,2,3]}},
     {13, fun() -> sets:to_list(sets:union([])) end, {ok,[]}},
     {14, fun() -> sets:size(sets:subtract(sets:from_list([1]), sets:from_list([1]))) end, {ok,0}}
    ].

%% EXPECT: ok
%% ordsets set algebra matches OTP 29.
%% Expected values were recorded from Erlang/OTP 29 running the same expressions.
-module(stdlib_ordsets).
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
    [{1, fun() -> ordsets:new() end, {ok,[]}},
     {2, fun() -> ordsets:size([a,b,c]) end, {ok,3}},
     {3, fun() -> ordsets:to_list([1,2]) end, {ok,[1,2]}},
     {4, fun() -> ordsets:is_set([1,2,3]) end, {ok,true}},
     {5, fun() -> ordsets:is_set([1,1,2]) end, {ok,false}},
     {6, fun() -> ordsets:is_set([2,1]) end, {ok,false}},
     {7, fun() -> ordsets:is_set(foo) end, {ok,false}},
     {8, fun() -> ordsets:del_element(2, [1,2,3]) end, {ok,[1,3]}},
     {9, fun() -> ordsets:del_element(9, [1,2,3]) end, {ok,[1,2,3]}},
     {10, fun() -> ordsets:filter(fun(X) -> X rem 2 =:= 0 end, [1,2,3,4]) end, {ok,[2,4]}},
     {11, fun() -> ordsets:fold(fun(X, A) -> X + A end, 0, [1,2,3]) end, {ok,6}},
     {12, fun() -> ordsets:union([1,3,5], [2,3,6]) end, {ok,[1,2,3,5,6]}},
     {13, fun() -> ordsets:union([], [1]) end, {ok,[1]}},
     {14, fun() -> ordsets:union([[1,2],[2,3],[9]]) end, {ok,[1,2,3,9]}},
     {15, fun() -> ordsets:union([]) end, {ok,[]}},
     {16, fun() -> ordsets:intersection([1,2,3,4], [2,4,6]) end, {ok,[2,4]}},
     {17, fun() -> ordsets:intersection([[1,2,3],[2,3,4],[3,4,5]]) end, {ok,[3]}},
     {18, fun() -> ordsets:is_disjoint([1,2], [3,4]) end, {ok,true}},
     {19, fun() -> ordsets:is_disjoint([1,2], [2,3]) end, {ok,false}},
     {20, fun() -> ordsets:is_subset([1,2], [1,2,3]) end, {ok,true}},
     {21, fun() -> ordsets:is_subset([1,4], [1,2,3]) end, {ok,false}},
     {22, fun() -> ordsets:union([1.0], [1]) end, {ok,[1.0]}}
    ].

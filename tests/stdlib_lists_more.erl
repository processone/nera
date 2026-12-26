%% EXPECT: ok
%% lists:concat, droplast, nthtail, search, umerge, uniq, zip3/4, zipwith3/5 and friends match OTP 29.
%% Expected values were recorded from Erlang/OTP 29 running the same expressions.
-module(stdlib_lists_more).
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
    [{1, fun() -> lists:concat([abc, 1, 2.5, "x"]) end, {ok,"abc12.50000000000000000000e+00x"}},
     {2, fun() -> lists:concat([]) end, {ok,[]}},
     {3, fun() -> lists:droplast([1,2,3]) end, {ok,[1,2]}},
     {4, fun() -> lists:droplast([1]) end, {ok,[]}},
     {5, fun() -> lists:droplast([]) end, {error,{error,function_clause}}},
     {6, fun() -> lists:flatlength([1,[2,[3,4]],[]]) end, {ok,4}},
     {7, fun() -> lists:keymap(fun(X) -> X * 2 end, 2, [{a,1},{b,2}]) end, {ok,[{a,2},{b,4}]}},
     {8, fun() -> lists:keymap(fun(X) -> X end, 3, [{a,1}]) end, {error,{error,badarg}}},
     {9, fun() -> lists:mapfoldr(fun(X, A) -> {X * 2, [X | A]} end, [], [1,2,3]) end, {ok,{[2,4,6],[1,2,3]}}},
     {10, fun() -> lists:mapfoldl(fun(X, A) -> {X * 2, [X | A]} end, [], [1,2,3]) end, {ok,{[2,4,6],[3,2,1]}}},
     {11, fun() -> lists:nthtail(2, [a,b,c,d]) end, {ok,[c,d]}},
     {12, fun() -> lists:nthtail(0, [a]) end, {ok,[a]}},
     {13, fun() -> lists:nthtail(3, [a,b]) end, {error,{error,function_clause}}},
     {14, fun() -> lists:search(fun(X) -> X > 2 end, [1,2,3,4]) end, {ok,{value,3}}},
     {15, fun() -> lists:search(fun(X) -> X > 9 end, [1,2,3,4]) end, {ok,false}},
     {16, fun() -> lists:sublist([a,b,c,d,e], 2, 3) end, {ok,[b,c,d]}},
     {17, fun() -> lists:sublist([a,b,c], 3, 10) end, {ok,[c]}},
     {18, fun() -> lists:sublist([a,b,c], 4, 1) end, {ok,[]}},
     {19, fun() -> lists:umerge([[1,3,5],[2,3,4],[5,6]]) end, {ok,[1,2,3,4,5,6]}},
     {20, fun() -> lists:umerge([[1,2]]) end, {ok,[1,2]}},
     {21, fun() -> lists:umerge([]) end, {ok,[]}},
     {22, fun() -> lists:umerge([1,2,3], [2,3,4]) end, {ok,[1,2,3,4]}},
     {23, fun() -> lists:umerge([1,1.0], [1]) end, {ok,[1,1.0]}},
     {24, fun() -> lists:umerge(fun(A, B) -> A >= B end, [5,3,1], [4,3,2]) end, {ok,[5,4,3,2,1]}},
     {25, fun() -> lists:uniq([1,2,1,3,2]) end, {ok,[1,2,3]}},
     {26, fun() -> lists:uniq([1,1.0,1]) end, {ok,[1,1.0]}},
     {27, fun() -> lists:uniq([]) end, {ok,[]}},
     {28, fun() -> lists:zip3([1,2,3], [a,b], [x,y,z], trim) end, {ok,[{1,a,x},{2,b,y}]}},
     {29, fun() -> lists:zip3([1,2], [a,b], [x,y], fail) end, {ok,[{1,a,x},{2,b,y}]}},
     {30, fun() -> lists:zip3([1,2,3], [a,b], [x], {pad, {0, z, w}}) end, {ok,[{1,a,x},{2,b,w},{3,z,w}]}},
     {31, fun() -> lists:zip3([1,2,3], [a,b], [x,y,z], fail) end, {error,{error,function_clause}}},
     {32, fun() -> lists:zipwith3(fun(A, B, C) -> A + B + C end, [1,2], [10,20], [100,200,300], trim) end, {ok,"o\x{de}"}},
     {33, fun() -> lists:zipwith3(fun(A, B, C) -> A + B + C end, [1], [10,20], [100], {pad, {0, 0, 0}}) end, {ok,[111,20]}},
     {34, fun() -> lists:zipwith3(fun(A, B, C) -> A + B + C end, [1,2], [10,20], [100,200]) end, {ok,"o\x{de}"}}
    ].

%% EXPECT: ok
%% orddict update, append, merge, fold and friends match OTP 29.
%% Expected values were recorded from Erlang/OTP 29 running the same expressions.
-module(stdlib_orddict).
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
    [{1, fun() -> orddict:new() end, {ok,[]}},
     {2, fun() -> orddict:size([{a,1},{b,2}]) end, {ok,2}},
     {3, fun() -> orddict:to_list([{a,1}]) end, {ok,[{a,1}]}},
     {4, fun() -> orddict:from_list([{b,2},{a,1},{b,3}]) end, {ok,[{a,1},{b,3}]}},
     {5, fun() -> orddict:store(c, 3, [{a,1},{b,2}]) end, {ok,[{a,1},{b,2},{c,3}]}},
     {6, fun() -> orddict:store(b, 9, [{a,1},{b,2}]) end, {ok,[{a,1},{b,9}]}},
     {7, fun() -> orddict:fetch(a, [{a,1},{b,2}]) end, {ok,1}},
     {8, fun() -> orddict:fetch(z, [{a,1}]) end, {error,{error,function_clause}}},
     {9, fun() -> orddict:fetch_keys([{a,1},{b,2}]) end, {ok,[a,b]}},
     {10, fun() -> orddict:find(a, [{a,1}]) end, {ok,{ok,1}}},
     {11, fun() -> orddict:find(z, [{a,1}]) end, {ok,error}},
     {12, fun() -> orddict:is_key(a, [{a,1}]) end, {ok,true}},
     {13, fun() -> orddict:is_key(z, [{a,1}]) end, {ok,false}},
     {14, fun() -> orddict:erase(a, [{a,1},{b,2}]) end, {ok,[{b,2}]}},
     {15, fun() -> orddict:erase(z, [{a,1}]) end, {ok,[{a,1}]}},
     {16, fun() -> orddict:append(a, 3, [{a,[1,2]}]) end, {ok,[{a,[1,2,3]}]}},
     {17, fun() -> orddict:append(c, 3, [{a,[1]}]) end, {ok,[{a,[1]},{c,[3]}]}},
     {18, fun() -> orddict:append_list(a, [3,4], [{a,[1,2]}]) end, {ok,[{a,[1,2,3,4]}]}},
     {19, fun() -> orddict:append_list(z, [3,4], []) end, {ok,[{z,[3,4]}]}},
     {20, fun() -> orddict:update(a, fun(V) -> V + 1 end, [{a,1},{b,2}]) end, {ok,[{a,2},{b,2}]}},
     {21, fun() -> orddict:update(z, fun(V) -> V + 1 end, [{a,1}]) end, {error,{error,function_clause}}},
     {22, fun() -> orddict:update(z, fun(V) -> V + 1 end, 0, [{a,1}]) end, {ok,[{a,1},{z,0}]}},
     {23, fun() -> orddict:update(a, fun(V) -> V + 1 end, 0, [{a,1}]) end, {ok,[{a,2}]}},
     {24, fun() -> orddict:update_counter(a, 5, [{a,1}]) end, {ok,[{a,6}]}},
     {25, fun() -> orddict:update_counter(b, 5, [{a,1}]) end, {ok,[{a,1},{b,5}]}},
     {26, fun() -> orddict:fold(fun(K, V, A) -> [{K, V} | A] end, [], [{a,1},{b,2}]) end, {ok,[{b,2},{a,1}]}},
     {27, fun() -> orddict:map(fun(_K, V) -> V * 10 end, [{a,1},{b,2}]) end, {ok,[{a,10},{b,20}]}},
     {28, fun() -> orddict:filter(fun(_K, V) -> V > 1 end, [{a,1},{b,2}]) end, {ok,[{b,2}]}},
     {29, fun() -> orddict:merge(fun(_K, A, B) -> A + B end, [{a,1},{b,2}], [{b,10},{c,3}]) end, {ok,[{a,1},{b,12},{c,3}]}},
     {30, fun() -> orddict:from_list([{1,a},{1.0,b}]) end, {ok,[{1.0,b}]}}
    ].

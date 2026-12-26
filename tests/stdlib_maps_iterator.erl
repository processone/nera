%% EXPECT: ok
%% maps:iterator/2 orderings match OTP 29.
%% Expected values were recorded from Erlang/OTP 29 running the same expressions.
-module(stdlib_maps_iterator).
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
    [{1, fun() -> begin I = maps:iterator(#{b => 1, a => 2, c => 3}, ordered), {K1, V1, I1} = maps:next(I), {K2, V2, I2} = maps:next(I1), {K3, V3, I3} = maps:next(I2), {K1, V1, K2, V2, K3, V3, maps:next(I3)} end end, {ok,{a,2,b,1,c,3,none}}},
     {2, fun() -> begin I = maps:iterator(#{b => 1, a => 2, c => 3}, reversed), {K1, _, I1} = maps:next(I), {K2, _, _} = maps:next(I1), {K1, K2} end end, {ok,{c,b}}},
     {3, fun() -> begin I = maps:iterator(#{1 => a, 3 => c, 2 => b}, fun(A, B) -> A > B end), {K1, _, I1} = maps:next(I), {K2, _, I2} = maps:next(I1), {K3, _, I3} = maps:next(I2), {K1, K2, K3, maps:next(I3)} end end, {ok,{3,2,1,none}}},
     {4, fun() -> maps:next(maps:iterator(#{}, ordered)) end, {ok,none}},
     {5, fun() -> maps:iterator(#{}, foo) end, {error,{error,badarg}}},
     {6, fun() -> maps:iterator(foo, ordered) end, {error,{error,badarg}}}
    ].

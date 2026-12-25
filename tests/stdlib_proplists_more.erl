%% EXPECT: ok
%% proplists compact, delete and split match OTP 29.
%% Expected values were recorded from Erlang/OTP 29 running the same expressions.
-module(stdlib_proplists_more).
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
    [{1, fun() -> proplists:compact([{a, true}, {b, 1}, c, {d, false}]) end, {ok,[a,{b,1},c,{d,false}]}},
     {2, fun() -> proplists:compact([]) end, {ok,[]}},
     {3, fun() -> proplists:delete(a, [{a, 1}, b, a, {c, 2}, {a, 3}]) end, {ok,[b,{c,2}]}},
     {4, fun() -> proplists:delete(z, [{a, 1}]) end, {ok,[{a,1}]}},
     {5, fun() -> proplists:split([{c, 2}, {e, 1}, a, {c, 3, 4}, d, {b, 5}, b], [a, b, c]) end, {ok,{[[a],[{b,5},b],[{c,2},{c,3,4}]],[{e,1},d]}}},
     {6, fun() -> proplists:split([], [a]) end, {ok,{[[]],[]}}},
     {7, fun() -> proplists:split([{a, 1}], []) end, {ok,{[],[{a,1}]}}}
    ].

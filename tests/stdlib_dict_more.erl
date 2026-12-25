%% EXPECT: ok
%% dict append, fold, merge, update and counters match OTP 29.
%% Expected values were recorded from Erlang/OTP 29 running the same expressions.
-module(stdlib_dict_more).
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
    [{1, fun() -> lists:sort(dict:to_list(dict:append(a, 3, dict:from_list([{a,[1,2]},{b,[]}])))) end, {ok,[{a,[1,2,3]},{b,[]}]}},
     {2, fun() -> lists:sort(dict:to_list(dict:append(c, 3, dict:from_list([{a,[1]}])))) end, {ok,[{a,[1]},{c,[3]}]}},
     {3, fun() -> lists:sort(dict:to_list(dict:append_list(a, [8,9], dict:from_list([{a,[1]}])))) end, {ok,[{a,[1,8,9]}]}},
     {4, fun() -> lists:sort(dict:fetch_keys(dict:from_list([{b,1},{a,2}]))) end, {ok,[a,b]}},
     {5, fun() -> dict:fold(fun(_K, V, A) -> V + A end, 0, dict:from_list([{a,1},{b,2}])) end, {ok,3}},
     {6, fun() -> lists:sort(dict:to_list(dict:merge(fun(_K, A, B) -> A + B end, dict:from_list([{a,1},{b,2}]), dict:from_list([{b,10},{c,3}])))) end, {ok,[{a,1},{b,12},{c,3}]}},
     {7, fun() -> lists:sort(dict:to_list(dict:update(a, fun(V) -> V * 2 end, dict:from_list([{a,4}])))) end, {ok,[{a,8}]}},
     {8, fun() -> dict:update(z, fun(V) -> V end, dict:from_list([{a,4}])) end, {error,{error,badarg}}},
     {9, fun() -> lists:sort(dict:to_list(dict:update(z, fun(V) -> V * 2 end, 7, dict:from_list([{a,4}])))) end, {ok,[{a,4},{z,7}]}},
     {10, fun() -> lists:sort(dict:to_list(dict:update(a, fun(V) -> V * 2 end, 7, dict:from_list([{a,4}])))) end, {ok,[{a,8}]}},
     {11, fun() -> lists:sort(dict:to_list(dict:update_counter(a, 3, dict:from_list([{a,4}])))) end, {ok,[{a,7}]}},
     {12, fun() -> lists:sort(dict:to_list(dict:update_counter(n, 3, dict:from_list([{a,4}])))) end, {ok,[{a,4},{n,3}]}}
    ].

%% EXPECT: ok
%% json encoding matches OTP 29.
%% Expected values were recorded from Erlang/OTP 29 running the same expressions.
-module(stdlib_json_encode).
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
    [{1, fun() -> iolist_to_binary(json:encode(1)) end, {ok,<<"1">>}},
     {2, fun() -> iolist_to_binary(json:encode(-12)) end, {ok,<<"-12">>}},
     {3, fun() -> iolist_to_binary(json:encode(1.5)) end, {ok,<<"1.5">>}},
     {4, fun() -> iolist_to_binary(json:encode(0.1)) end, {ok,<<"0.1">>}},
     {5, fun() -> iolist_to_binary(json:encode(null)) end, {ok,<<"null">>}},
     {6, fun() -> iolist_to_binary(json:encode(true)) end, {ok,<<"true">>}},
     {7, fun() -> iolist_to_binary(json:encode(false)) end, {ok,<<"false">>}},
     {8, fun() -> iolist_to_binary(json:encode(atom)) end, {ok,<<"\"atom\"">>}},
     {9, fun() -> iolist_to_binary(json:encode(<<"text">>)) end, {ok,<<"\"text\"">>}},
     {10, fun() -> iolist_to_binary(json:encode(<<"q\"b\\n\n\r\t\b\f\x01 x">>)) end, {ok,<<"\"q\\\"b\\\\n\\n\\r\\t\\b\\f\\u0001 x\"">>}},
     {11, fun() -> iolist_to_binary(json:encode(<<"caf\x{e9}"/utf8>>)) end, {ok,<<"\"caf\x{c3}\x{a9}\"">>}},
     {12, fun() -> iolist_to_binary(json:encode([])) end, {ok,<<"[]">>}},
     {13, fun() -> iolist_to_binary(json:encode([1, <<"a">>, null, [2, [3]]])) end, {ok,<<"[1,\"a\",null,[2,[3]]]">>}},
     {14, fun() -> iolist_to_binary(json:encode(#{})) end, {ok,<<"{}">>}},
     {15, fun() -> iolist_to_binary(json:encode(#{<<"k">> => 1})) end, {ok,<<"{\"k\":1}">>}},
     {16, fun() -> iolist_to_binary(json:encode(#{a => 1})) end, {ok,<<"{\"a\":1}">>}},
     {17, fun() -> iolist_to_binary(json:encode(#{1 => 2})) end, {ok,<<"{\"1\":2}">>}},
     {18, fun() -> iolist_to_binary(json:encode(#{<<"o">> => #{<<"p">> => [true, false]}})) end, {ok,<<"{\"o\":{\"p\":[true,false]}}">>}},
     {19, fun() -> iolist_to_binary(json:encode({a})) end, {error,{error,unsupported_type}}},
     {20, fun() -> iolist_to_binary(json:encode(self())) end, {error,{error,unsupported_type}}},
     {21, fun() -> iolist_to_binary(json:encode(#{<<"a">> => 1}, fun(V, E) -> json:encode_value(V, E) end)) end, {ok,<<"{\"a\":1}">>}},
     {22, fun() -> iolist_to_binary(json:encode([1, 2], fun([_ | _] = L, E) -> json:encode_list(L, E); (V, E) -> json:encode_value(V * 10, E) end)) end, {ok,<<"[10,20]">>}},
     {23, fun() -> iolist_to_binary(json:encode_value(7, fun json:encode_value/2)) end, {ok,<<"7">>}},
     {24, fun() -> iolist_to_binary(json:encode_atom(null, fun json:encode_value/2)) end, {ok,<<"null">>}},
     {25, fun() -> iolist_to_binary(json:encode_atom(foo, fun json:encode_value/2)) end, {ok,<<"\"foo\"">>}},
     {26, fun() -> iolist_to_binary(json:encode_list([1, 2, 3], fun json:encode_value/2)) end, {ok,<<"[1,2,3]">>}},
     {27, fun() -> iolist_to_binary(json:encode_list([], fun json:encode_value/2)) end, {ok,<<"[]">>}},
     {28, fun() -> iolist_to_binary(json:encode_key_value_list([{a, 1}, {<<"b">>, [true]}], fun json:encode_value/2)) end, {ok,<<"{\"a\":1,\"b\":[true]}">>}},
     {29, fun() -> iolist_to_binary(json:encode_key_value_list([], fun json:encode_value/2)) end, {ok,<<"{}">>}},
     {30, fun() -> iolist_to_binary(json:encode_key_value_list([{k, <<"v">>}], fun(V, E) -> json:encode_value(V, E) end)) end, {ok,<<"{\"k\":\"v\"}">>}},
     {31, fun() -> json:decode(iolist_to_binary(json:encode(#{<<"x">> => [1, 2.5, null, <<"s">>]}))) end, {ok,#{<<"x">> => [1,2.5,null,<<"s">>]}}}
    ].

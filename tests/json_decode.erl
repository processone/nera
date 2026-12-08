%% EXPECT: ok
%% Cowlib's fixture generators call json:decode/1 and, to keep a number's
%% digits, json:decode/3 with a float callback; both were missing natively.
%% Expected values were taken from BEAM.
-module(json_decode).
-export([test/0]).

test() ->
    {ok, Fixture} = file:read_file("tests/include/wildcard/number.json"),
    [#{<<"name">> := <<"basic number">>}] = json:decode(Fixture),

    Values = json:decode(<<" [1, -0, 1.5, 1e5, -2.5e-3, true, false, null] ">>),
    [1, 0, 1.5, 1.0e5, -0.0025, true, false, null] = Values,
    #{<<"a">> := 1, <<"b">> := #{}} = json:decode(<<"{\"a\":1,\"b\":{},\"a\":2}">>),
    Text = json:decode(<<"\"\\ud83d\\ude00 \\u00e9 \\/\\n\\\"\\\\ é"/utf8, "\"">>),
    Text = <<16#1F600/utf8, " ", 16#E9/utf8, " /\n\"\\ ", 16#E9/utf8>>,

    Digits = fun(Token) -> {digits, Token} end,
    {[{digits, <<"0.0015">>}, {digits, <<"1.0e5">>}, {digits, <<"-0.50E+1">>}], ok, <<" tail">>} =
        json:decode(<<"[0.0015, 1E5, -0.50E+1] tail">>, ok, #{float => Digits}),
    {#{{key, <<"k">>} := [{key, <<"v">>}, nil]}, acc, <<>>} =
        json:decode(<<"{\"k\":[\"v\",null]} ">>, acc,
                    #{string => fun(S) -> {key, S} end, null => nil}),
    Count = fun(_, N) -> N + 1 end,
    {{3, 0}, 0, <<>>} =
        json:decode(<<"[7,8,9]">>, 0, #{array_start => fun(_) -> 0 end,
                                        array_push => Count,
                                        array_finish => fun(N, Old) -> {{N, Old}, Old} end}),

    unexpected_end = reason(<<"[1,">>),
    unexpected_end = reason(<<"\"abc">>),
    {invalid_byte, $]} = reason(<<"[1,]">>),
    {invalid_byte, $\s} = reason(<<"[1] 2">>),
    {invalid_byte, 160} = reason(<<$", 16#ED, 16#A0, 16#80, $">>),
    {unexpected_sequence, <<"\\udc00">>} = reason(<<"\"\\udc00\"">>),
    {unexpected_sequence, <<"1.0e400">>} = reason(<<"1e400">>),

    Deep = <<(binary:copy(<<"[">>, 100000))/binary, (binary:copy(<<"]">>, 100000))/binary>>,
    100000 = depth(json:decode(Deep), 1),
    io:format("ok~n").

reason(Json) ->
    try json:decode(Json) of
        Value -> {decoded, Value}
    catch
        error:Reason -> Reason
    end.

depth([], N) -> N;
depth([Inner], N) -> depth(Inner, N + 1).

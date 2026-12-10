%% EXPECT: float_conversion_options_ok
%% OTP 29 regression: fixed rounding and the shared float conversion options.
-module(float_conversion_options).
-export([test/0]).

test() ->
    lists:foreach(fun check_text/1, [
        {1.45, [{decimals, 1}], "1.5"},
        {0.045, [{decimals, 2}], "0.05"},
        {-0.25, [{decimals, 1}], "-0.3"},
        {2.5, [{decimals, 0}], "3"},
        {0.999, [{decimals, 2}], "1.00"},
        {0.999, [compact, {decimals, 2}], "1.0"},
        {-5.0e-324, [{decimals, 4}, compact], "-0.0"},
        {9.5367431640625e-7, [{decimals, 19}], "0.0000009536743164062"},
        {9007199254740980.0, [{decimals, 0}, compact], "9007199254740980"},
        {9007199254741000.0, [{decimals, 0}, compact], "9007199254741"},
        {1.25, [{decimals, 4294967297}], "1.3"},
        {1.25, [short, {scientific, 4294967295}], "1.250000e+00"},
        {1.25, [short, {scientific, 2}, {decimals, 4}, compact], "1.25"},
        {1.25, [{decimals, 2}, {scientific, 1}, compact], "1.2e+00"},
        {1.25, [{decimals, 65536}, short], "1.25"},
        {1.25, [{decimals, -576460752303423488}, short], "1.25"},
        {1.25, [{decimals, 253}], "1.25" ++ lists:duplicate(251, $0)},
        {1.25, [{scientific, 249}], "1.25" ++ lists:duplicate(247, $0) ++ "e+00"}
    ]),
    lists:foreach(fun check_badarg/1, [
        {1, [short]},
        {1.25, short},
        {1.25, [short | bad_tail]},
        {1.25, [unknown, short]},
        {1.25, [1]},
        {1.25, [{decimals, 2, extra}]},
        {1.25, [{decimals, 1.0}, short]},
        {1.25, [{decimals, 576460752303423488}, short]},
        {1.25, [{scientific, 1 bsl 80}, short]},
        {1.25, [{decimals, -1}]},
        {1.25, [{decimals, 254}]},
        {-1.25, [compact, {decimals, 253}]},
        {1.25, [{scientific, 250}]},
        {1.0e100, [{scientific, 249}]},
        {1.25, [{decimals, 65536}]},
        {1.25, [{scientific, 65536}]}
    ]),
    io:format("float_conversion_options_ok~n").

check_text({V, Options, Text}) ->
    Bytes = list_to_binary(Text),
    Text = float_to_list(V, Options),
    Bytes = float_to_binary(V, Options),
    Text = apply(erlang, id(float_to_list), [V, Options]),
    Bytes = apply(erlang, id(float_to_binary), [V, Options]),
    List = fun erlang:float_to_list/2,
    Binary = fun erlang:float_to_binary/2,
    Text = List(V, Options),
    Bytes = Binary(V, Options).

check_badarg({V, Options}) ->
    badarg = failure(fun() -> float_to_list(V, Options) end),
    badarg = failure(fun() -> float_to_binary(V, Options) end),
    badarg = failure(fun() -> apply(erlang, id(float_to_list), [V, Options]) end),
    badarg = failure(fun() -> apply(erlang, id(float_to_binary), [V, Options]) end),
    List = fun erlang:float_to_list/2,
    Binary = fun erlang:float_to_binary/2,
    badarg = failure(fun() -> List(V, Options) end),
    badarg = failure(fun() -> Binary(V, Options) end).

failure(Fun) ->
    try Fun() of Value -> {unexpected, Value}
    catch error:Reason -> Reason end.

id(Value) -> Value.

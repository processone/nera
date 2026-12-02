%% EXPECT: 9.00719925474099200000e+15|1.00000000000000002082e-03|1.00e+00 float_to_binary_text_ok
%% Regression: float_to_binary/1 and scientific float_to_binary/2 wrote
%% exponents as e15, e-3 and e0 where BEAM writes e+15, e-03 and e+00.
%% Expected text was read from OTP 29; run unchanged natively and on BEAM.
-module(float_to_binary_text).
-export([test/0]).

test() ->
    %% Default conversion keeps twenty decimals and writes a signed exponent
    %% padded to at least two digits.
    lists:foreach(fun({V, Text}) ->
        Text = float_to_binary(id(V)),
        Text = float_to_binary(id(V), []),
        Text = apply(erlang, id(float_to_binary), [V]),
        Text = apply(erlang, id(float_to_binary), [V, []]),
        Convert = fun erlang:float_to_binary/1,
        Text = Convert(V)
    end, [{9007199254740992.0, <<"9.00719925474099200000e+15">>},
          {0.001, <<"1.00000000000000002082e-03">>},
          {0.0, <<"0.00000000000000000000e+00">>},
          {-0.0, <<"-0.00000000000000000000e+00">>},
          {1.0e100, <<"1.00000000000000001590e+100">>},
          {5.0e-324, <<"4.94065645841246544177e-324">>}]),
    %% Scientific options write the same exponent. float_to_binary/2 also
    %% preferred short, then scientific, over the last format given, ignored
    %% a negative scientific precision and rounded fixed halves to even.
    lists:foreach(fun({V, Options, Text}) ->
        Text = float_to_binary(id(V), id(Options)),
        Text = apply(erlang, id(float_to_binary), [V, Options]),
        Convert = fun erlang:float_to_binary/2,
        Text = Convert(V, Options)
    end, [{1.0, [{scientific, 2}], <<"1.00e+00">>},
          {1.25, [{scientific, 0}], <<"1e+00">>},
          {0.001, [{scientific, 3}], <<"1.000e-03">>},
          {-9007199254740992.0, [{scientific, 4}], <<"-9.0072e+15">>},
          {1.0e100, [{scientific, 1}], <<"1.0e+100">>},
          {5.0e-324, [{scientific, 1}], <<"4.9e-324">>},
          {1.0, [{scientific, -1}], <<"1.000000e+00">>},
          {1.0, [{scientific, 2}, compact], <<"1.00e+00">>},
          {1.0, [short, {scientific, 3}], <<"1.000e+00">>},
          {1.0, [{scientific, 3}, short], <<"1.0">>},
          {1.25, [{decimals, 2}, {scientific, 3}], <<"1.250e+00">>},
          {1.25, [{scientific, 2}, {decimals, 3}], <<"1.250">>},
          {1.25, [{decimals, 1}], <<"1.3">>}]),
    %% Invalid options and text beyond the 255-byte conversion limit used to
    %% be formatted; BEAM raises badarg.
    255 = byte_size(float_to_binary(id(1.25), [{scientific, 249}])),
    255 = byte_size(float_to_binary(id(1.25), [{decimals, 253}])),
    lists:foreach(fun(Options) ->
        badarg = failure(fun() -> float_to_binary(id(1.0), Options) end)
    end, [bad, [short | bad], [unknown], [1], [{decimals, -1}],
          [{decimals, 254}], [{scientific, 250}],
          [{decimals, 1.0}], [{decimals, 2, extra}]]),
    badarg = failure(fun() -> float_to_binary(id(1), []) end),
    badarg = failure(fun() -> float_to_binary(id(1)) end),
    ok = io:format("~s|~s|~s float_to_binary_text_ok~n",
                   [float_to_binary(id(9007199254740992.0)),
                    float_to_binary(id(0.001)),
                    float_to_binary(id(1.0), [{scientific, 2}])]).

failure(Fun) ->
    try Fun() of Value -> {unexpected, Value}
    catch error:Reason -> Reason end.
id(V) -> V.

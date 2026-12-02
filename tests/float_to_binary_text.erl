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
    lists:foreach(fun({V, Options, Text}) ->
        Text = float_to_binary(id(V), id(Options)),
        Text = apply(erlang, id(float_to_binary), [V, Options]),
        Convert = fun erlang:float_to_binary/2,
        Text = Convert(V, Options)
    end, [{1.0, [{scientific, 2}], <<"1.00e+00">>},
          {1.25, [{scientific, 0}], <<"1e+00">>},
          {0.001, [{scientific, 3}], <<"1.000e-03">>},
          {1.0e-10, [{scientific, 2}], <<"1.00e-10">>},
          {-9007199254740992.0, [{scientific, 4}], <<"-9.0072e+15">>},
          {1.0e100, [{scientific, 1}], <<"1.0e+100">>},
          {5.0e-324, [{scientific, 1}], <<"4.9e-324">>}]),
    ok = io:format("~s|~s|~s float_to_binary_text_ok~n",
                   [float_to_binary(id(9007199254740992.0)),
                    float_to_binary(id(0.001)),
                    float_to_binary(id(1.0), [{scientific, 2}])]).

id(V) -> V.

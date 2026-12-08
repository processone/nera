%% EXPECT: float_bigint_rounding_ok
%% Regression: float/1, float arithmetic, math:pow/2 and float binary
%% segments rounded a big integer just above halfway between two floats
%% toward zero when its top 64-bit word was partly filled: set bits in the
%% third word or below could be lost. BEAM rounds to the nearest float, ties
%% to even. Expected values are OTP 29's. Run this fixture on native Nera
%% and BEAM.
-module(float_bigint_rounding).
-export([test/0]).

test() ->
    Cases =
        [%% Just above halfway: rounds up.
         {(1 bsl 200) + (1 bsl 147) + (1 bsl 60), 1.6069380442589906e60},
         {-((1 bsl 200) + (1 bsl 147) + (1 bsl 60)), -1.6069380442589906e60},
         {(1 bsl 999) + (1 bsl 946) + (1 bsl 63), 5.357543035931338e300},
         %% 65 bits: the shortest integers longer than one 64-bit word.
         {(1 bsl 64) + (1 bsl 11) + 1, 1.8446744073709556e19},
         %% Exactly halfway: rounds to the float with an even mantissa.
         {(1 bsl 200) + (1 bsl 147), 1.6069380442589903e60},
         {(1 bsl 200) + (1 bsl 148) + (1 bsl 147), 1.606938044258991e60},
         {(1 bsl 999) + (1 bsl 946), 5.357543035931337e300}],
    lists:foreach(
      fun({N, F} = Case) ->
              Case = {N, float(id(N))},
              F = erlang:float(id(N)),
              F = apply(erlang, float, [id(N)]),
              F = (fun erlang:float/1)(id(N)),
              yes = if_float_is(N, F),
              %% Float arithmetic converts the integer the same way.
              F = id(N) + 0.0,
              F = 0.0 + id(N),
              F = id(N) - 0.0,
              F = id(N) * 1.0,
              F = id(N) / 1,
              F = id(N) / 1.0,
              F = math:pow(id(N), 1),
              <<Segment/float>> = <<(id(N))/float>>,
              F = Segment
      end, Cases),
    io:format("float_bigint_rounding_ok~n"),
    ok.

if_float_is(N, F) when float(N) =:= F -> yes;
if_float_is(_, _) -> no.

id(X) -> X.

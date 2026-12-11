%% EXPECT: binary_float32_rounding_ok
%% OTP 29 rounds small integers directly to binary32. An intermediate
%% binary64 can erase a one-bit difference from a binary32 midpoint.
-module(binary_float32_rounding).
-export([test/0]).

test() ->
    Base = 1 bsl 55,
    Half = 1 bsl 31,
    %% OTP switches to rounding through binary64 at this positive boundary.
    Limit = 1 bsl 59,
    Cases =
        [
            {Base + Half + 1, <<91, 0, 0, 1>>},
            {-(Base + Half + 1), <<219, 0, 0, 1>>},
            {Base + Half, <<91, 0, 0, 0>>},
            {Base + 3 * Half - 1, <<91, 0, 0, 1>>},
            {Base + 3 * Half, <<91, 0, 0, 2>>},
            {Limit - (1 bsl 34) - 1, <<92, 255, 255, 255>>},
            {Limit + (1 bsl 35) + 1, <<93, 0, 0, 0>>},
            {-(Limit + (1 bsl 35) + 1), <<221, 0, 0, 0>>}
        ],
    lists:foreach(fun check/1, Cases),
    io:format("binary_float32_rounding_ok~n"),
    ok.

check({N, Expected}) -> Expected = <<N:32/float>>.

%% EXPECT: bigint_shift_limits_ok
%% OTP 29 shift contract: growth past the bignum limit raises system_limit;
%% zero and arithmetic right shifts do not need a large result.
-module(bigint_shift_limits).
-export([test/0]).

test() ->
    Huge = id(1) bsl 100,
    {error, system_limit} = outcome(fun() -> 1 bsl Huge end),
    0 = 0 bsl Huge,
    0 = 1 bsr Huge,
    -1 = -Huge bsr Huge,
    0 = 1 bsl -Huge,
    {error, system_limit} = outcome(fun() -> 1 bsr -Huge end),
    {error, badarith} = outcome(fun() -> id(bad) bsl Huge end),
    {error, badarith} = outcome(fun() -> 0 bsl id(1.0) end),

    %% OTP's 64-bit BIG_ARITY_MAX gives 65,535 magnitude words of 64 bits.
    %% Check the limit with a bounded allocation before trying the wider count.
    Last = id(64 * 65535 - 1),
    1 = (1 bsl Last) bsr Last,
    {error, system_limit} = outcome(fun() -> 2 bsl Last end),
    Wide = id(1) bsl 40,
    {error, system_limit} = outcome(fun() -> erlang:'bsl'(1, Wide) end),

    io:format("bigint_shift_limits_ok~n"),
    ok.

outcome(F) ->
    try F() catch Class:Reason -> {Class, Reason} end.

id(X) -> X.

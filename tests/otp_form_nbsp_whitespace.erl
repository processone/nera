%% EXPECT: otp_form_nbsp_whitespace_ok
%% U+00A0 NO-BREAK SPACE is whitespace to erl_scan (hackney src/hackney_happy.erl).
-module(otp_form_nbsp_whitespace).
-export([test/0]).

test() ->
  X = 1,
    Y = [X, 2],
    [1, 2] = Y,
    "a b" = [$a, 16#a0, $b],
    io:format("otp_form_nbsp_whitespace_ok~n"),
    ok.

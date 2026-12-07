%% EXPECT_COMPILE_ERROR: illegal character
%% OTP's scanner rejects a \x escape without two hexadecimal digits as an
%% illegal character; it does not keep the backslash and read on.
-module(illegal_escape).
-export([test/0]).

test() ->
    "\x4g".

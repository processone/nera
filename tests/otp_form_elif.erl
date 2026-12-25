%% EXPECT: otp_form_elif_ok
%% OTP 29 -elif: the first true branch is taken and later -elif conditions
%% are not evaluated, so they may use undefined macros.
-module(otp_form_elif).
-export([test/0]).

-define(LEVEL, 2).

-if(?LEVEL >= 3).
pick() -> three.
-elif(?LEVEL >= 2).
pick() -> two.
-elif(?UNDEFINED_AFTER_TAKEN > 0).
pick() -> never.
-else.
pick() -> other.
-endif.

-if(false).
first() -> first.
-elif(false).
first() -> second.
-else.
first() -> else_branch.
-endif.

-if(true).
taken() -> if_branch.
-elif(true).
taken() -> elif_branch.
-endif.

-if(false).
-if(true).
nested() -> inner_if.
-elif(true).
nested() -> inner_elif.
-endif.
-elif(true).
nested() -> outer_elif.
-endif.

test() ->
    two = pick(),
    else_branch = first(),
    if_branch = taken(),
    outer_elif = nested(),
    io:format("otp_form_elif_ok~n"),
    ok.

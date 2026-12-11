%% EXPECT: [fun lists:reverse/1] [fun erlang:'+'/2]
%% OTP 29 compatibility: ~p prints external funs with their module, name and
%% arity, quoting operator names as atoms.
-module(external_fun_format).
-export([test/0]).

test() ->
    io:format("[~p] [~p]~n", [fun lists:reverse/1, fun erlang:'+'/2]).

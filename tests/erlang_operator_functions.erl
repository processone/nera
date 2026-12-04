%% EXPECT: erlang_operator_functions_ok
%% Every operator is also a function of the erlang module, so code written
%% for BEAM may call erlang:'+'(1, 2) and pass fun erlang:'+'/2 like any
%% other function. Each of the 29 operator functions OTP 29 exports returns
%% the operator's value or raises its error when called by name, from a
%% guard or comprehension filter, as a last call, through a fun reference,
%% apply/3 and a computed module and function. Run this same fixture on
%% native Nera and BEAM.
-module(erlang_operator_functions).
-export([test/0]).

test() ->
    named_calls(),
    named_call_errors(),
    small = guard(1),
    big = guard(5),
    small = guard(a),
    [5] = [X || X <- [a, 1, 5], erlang:'+'(X, 1) > 2],
    42 = last_call(21),
    funs(),
    applied(),
    sends(),
    io:format("erlang_operator_functions_ok~n"),
    ok.

named_calls() ->
    3 = erlang:'+'(1, 2),
    3.5 = erlang:'+'(1.5, 2),
    9223372036854775808 = erlang:'+'(1 bsl 62, 1 bsl 62),
    2 = erlang:'-'(5, 3),
    20 = erlang:'*'(4, 5),
    3.5 = erlang:'/'(7, 2),
    3 = erlang:'div'(7, 2),
    -1 = erlang:'rem'(-7, 2),
    8 = erlang:'band'(12, 10),
    14 = erlang:'bor'(12, 10),
    6 = erlang:'bxor'(12, 10),
    8 = erlang:'bsl'(1, 3),
    4 = erlang:'bsr'(16, 2),
    -6 = erlang:'bnot'(5),
    3 = erlang:'+'(3),
    -3 = erlang:'-'(3),
    false = erlang:'not'(true),
    false = erlang:'and'(true, false),
    true = erlang:'or'(false, true),
    false = erlang:'xor'(true, true),
    true = erlang:'=='(1, 1.0),
    true = erlang:'/='(1, 2.0),
    true = erlang:'=<'(1, 1),
    true = erlang:'<'(1, a),
    true = erlang:'>='(b, a),
    false = erlang:'>'({1}, [1]),
    false = erlang:'=:='(1, 1.0),
    true = erlang:'=/='(1, 1.0),
    [1, 2] = erlang:'++'([1], [2]),
    [2, 1] = erlang:'--'([1, 2, 1], [1]),
    ok.

named_call_errors() ->
    {error, badarith} = outcome(fun() -> erlang:'+'(id(a), 1) end),
    {error, badarith} = outcome(fun() -> erlang:'/'(1, id(0)) end),
    {error, badarith} = outcome(fun() -> erlang:'+'(id(a)) end),
    {error, badarg} = outcome(fun() -> erlang:'not'(id(1)) end),
    {error, badarg} = outcome(fun() -> erlang:'and'(id(1), true) end),
    {error, badarg} = outcome(fun() -> erlang:'++'(id(a), [1]) end),
    ok.

%% A raising operator function fails the guard instead of the call.
guard(X) when erlang:'+'(X, 1) > 3 -> big;
guard(_) -> small.

last_call(X) -> erlang:'*'(X, 2).

funs() ->
    6 = lists:foldl(fun erlang:'+'/2, 0, [1, 2, 3]),
    [a, b, c] = lists:foldr(fun erlang:'++'/2, [], [[a], [b], [c]]),
    [-1, -2] = lists:map(fun erlang:'-'/1, [1, 2]),
    [3, 2, 1] = lists:sort(fun erlang:'>='/2, [1, 3, 2]),
    [false] = lists:filter(fun erlang:'not'/1, [true, false]),
    true = is_function(fun erlang:'+'/2, 2),
    Rem = fun erlang:'rem'/2,
    1 = Rem(7, 2),
    {error, badarith} = outcome(fun() -> Rem(7, id(0)) end),
    ok.

applied() ->
    M = id(erlang),
    Cases = [{'+', [1, 2], 3}, {'-', [5, 3], 2}, {'*', [4, 5], 20},
             {'/', [7, 2], 3.5}, {'div', [7, 2], 3}, {'rem', [-7, 2], -1},
             {'band', [12, 10], 8}, {'bor', [12, 10], 14},
             {'bxor', [12, 10], 6}, {'bsl', [1, 3], 8}, {'bsr', [16, 2], 4},
             {'bnot', [5], -6}, {'+', [3], 3}, {'-', [3], -3},
             {'not', [true], false}, {'and', [true, false], false},
             {'or', [false, true], true}, {'xor', [true, true], false},
             {'==', [1, 1.0], true}, {'/=', [1, 2.0], true},
             {'=<', [1, 1], true}, {'<', [1, a], true}, {'>=', [b, a], true},
             {'>', [{1}, [1]], false}, {'=:=', [1, 1.0], false},
             {'=/=', [1, 1.0], true}, {'++', [[1], [2]], [1, 2]},
             {'--', [[1, 2, 1], [1]], [2, 1]}],
    [{Op, Args, Want} = {Op, Args, apply(erlang, Op, Args)} || {Op, Args, Want} <- Cases],
    [{Op, Want} = {Op, dynamic(M, Op, Args)} || {Op, Args, Want} <- Cases],
    {error, badarith} = outcome(fun() -> apply(erlang, '+', [id(a), 1]) end),
    {error, badarg} = outcome(fun() -> M:'not'(1) end),
    ok.

dynamic(M, F, [A]) -> M:F(A);
dynamic(M, F, [A, B]) -> M:F(A, B).

sends() ->
    hi = erlang:'!'(self(), hi),
    Send = fun erlang:'!'/2,
    there = Send(self(), there),
    again = apply(erlang, '!', [self(), again]),
    [hi, there, again] = [receive Msg -> Msg after 1000 -> timeout end || _ <- [1, 2, 3]],
    ok.

outcome(F) ->
    try F() of
        Value -> {ok, Value}
    catch
        Class:Reason -> {Class, Reason}
    end.

id(X) -> X.

%% EXPECT: throw_fun_ref_ok
%% throw is an ordinary function of the erlang module, not a reserved word,
%% so fun erlang:throw/1 names it like any other function and erlc builds it.
%% Calling the fun throws its argument, as a direct throw/1 call does, whether
%% the name is written plain or quoted, the module is computed, the fun is
%% local, or another function calls it. Run this same fixture on native Nera
%% and BEAM.
-module(throw_fun_ref).
-export([test/0]).

test() ->
    F = fun erlang:throw/1,
    {throw, x} = outcome(F, x),
    {throw, quoted} = outcome(fun erlang:'throw'/1, quoted),
    M = id(erlang),
    {throw, computed} = outcome(fun M:throw/1, computed),
    {throw, local} = outcome(fun throw/1, local),
    {throw, applied} = outcome(fun(X) -> apply(F, [X]) end, applied),
    {throw, mapped} = outcome(fun(X) -> lists:map(F, [X]) end, mapped),
    io:format("throw_fun_ref_ok~n"),
    ok.

outcome(F, X) ->
    try F(X) of
        Value -> {returned, Value}
    catch
        Class:Reason -> {Class, Reason}
    end.

id(X) -> X.

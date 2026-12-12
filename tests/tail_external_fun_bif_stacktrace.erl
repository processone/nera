%% EXPECT: tail_external_fun_bif_stacktrace_ok
%% A failing tail call through an external fun keeps the BIF and the actual
%% arguments, but not the Erlang function that called the fun.
-module(tail_external_fun_bif_stacktrace).
-export([test/0]).

test() ->
    ok = check(binary, part, [<<"payload">>, 4, 8], badarg, fun binary:part/3),
    ok = check(erlang, hd, [[]], badarg, fun erlang:hd/1),
    ok = check(erlang, element, [3, {packet, <<"payload">>}], badarg, fun erlang:element/2),
    ok = check(maps, get, [missing, #{}], {badkey, missing}, fun maps:get/2),
    ok = check_rethrow(),
    io:format("tail_external_fun_bif_stacktrace_ok~n"),
    ok.

check(Module, Bif, Args, Reason, Fun) ->
    Trace = capture(Reason, fun() -> invoke_tail(Fun, Args) end),
    top(Module, Bif, Args, capture, Trace).

check_rethrow() ->
    Args = [-1],
    Trace = capture(badarith, fun() -> with_unmatched_catch(fun math:sqrt/1, Args) end),
    top(math, sqrt, Args, with_unmatched_catch, Trace).

with_unmatched_catch(Fun, Args) ->
    try invoke_tail(Fun, Args) catch error:badarg -> error(unexpected_badarg) end.

capture(Reason, F) ->
    try F() of
        Value -> error({expected_exception, Reason, Value})
    catch error:Reason:Trace -> Trace
    end.

invoke_tail(Fun, [A]) -> Fun(A);
invoke_tail(Fun, [A, B, C]) -> Fun(A, B, C);
invoke_tail(Fun, Args) -> apply(Fun, Args).

top(Module, Bif, Args, Catcher, Trace) ->
    [{Module, Bif, Args, _}, {?MODULE, Catcher, 2, _} | _] = Trace,
    io:format("~w:~w ~w, then ~w:~w/2~n", [Module, Bif, Args, ?MODULE, Catcher]),
    ok.

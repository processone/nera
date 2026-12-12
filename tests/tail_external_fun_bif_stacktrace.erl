%% EXPECT: tail_external_fun_bif_stacktrace_ok
%% A failing tail call through an external fun keeps the BIF and the actual
%% arguments, but not the Erlang function that called the fun.
-module(tail_external_fun_bif_stacktrace).
-export([test/0]).

test() ->
    ok = check(hd, [[]], fun erlang:hd/1),
    ok = check(element, [3, {packet, <<"payload">>}], fun erlang:element/2),
    io:format("tail_external_fun_bif_stacktrace_ok~n"),
    ok.

check(Bif, Args, Fun) ->
    Trace = capture(Fun, Args),
    [{erlang, Bif, Args, _}, {?MODULE, capture, 2, _} | _] = Trace,
    io:format("erlang:~w ~w, then ~w:capture/2~n", [Bif, Args, ?MODULE]),
    ok.

capture(Fun, Args) ->
    try invoke_tail(Fun, Args) of
        Value -> error({expected_badarg, Value})
    catch error:badarg:Trace -> Trace
    end.

invoke_tail(Fun, [A]) -> Fun(A);
invoke_tail(Fun, Args) -> apply(Fun, Args).

%% EXPECT: tail_bif_stacktrace_ok
%% A failing tail-position MFA call to a BIF captures the actual arguments
%% before the Erlang call site, in the same order as BEAM.
-module(tail_bif_stacktrace).
-export([test/0, from_hd/1]).

test() ->
    ok = check_hd(),
    ok = check_element(),
    ok = check_remote(),
    io:format("tail_bif_stacktrace_ok~n"),
    ok.

check_hd() ->
    Line = ?LINE + 14,
    Trace = capture(badarg, fun() -> deep(10, fun() -> from_hd([]) end) end),
    ok = top(hd, [[]], from_hd, 1, Line, Trace),
    8 = length(Trace),
    {Pid, Ref} = spawn_monitor(?MODULE, from_hd, [[]]),
    receive
        {'DOWN', Ref, process, Pid, {badarg, DownTrace}} ->
            ok = top(hd, [[]], from_hd, 1, Line, DownTrace)
    after 5000 -> error(missing_down)
    end,
    check_rethrows(Line).

from_hd(Input) ->
    List = input(Input),
    apply(erlang, hd, [List]).

input(List) -> List.

%% Cleanup and an unmatched catch must propagate the original BIF frame.
check_rethrows(Line) ->
    Input = {packet, 17},
    Cleanup = capture(badarg, fun() -> with_cleanup(Input) end),
    receive cleanup_completed -> ok after 0 -> error(missing_cleanup) end,
    Unmatched = capture(badarg, fun() -> with_unmatched_catch(Input) end),
    io:format("after cleanup: "),
    ok = top(hd, [Input], from_hd, 1, Line, Cleanup),
    io:format("after unmatched catch: "),
    top(hd, [Input], from_hd, 1, Line, Unmatched).

with_cleanup(Input) ->
    try from_hd(Input) after self() ! cleanup_completed end.

with_unmatched_catch(Input) ->
    try from_hd(Input) catch error:badarith -> error(unexpected_badarith) end.

deep(0, F) -> {result, F()};
deep(N, F) -> {next, deep(N - 1, F)}.

check_element() ->
    Input = {alpha, <<"payload">>},
    Trace = capture(badarg, fun() -> from_nested(Input) end),
    top(element, [3, Input], from_nested, 1, ?LINE + 2, Trace).

from_nested(Input) -> apply(erlang, apply, [erlang, element, [3, Input]]).

check_remote() ->
    Input = <<"payload">>,
    Trace = capture(badarg, fun() -> from_remote(erlang, tl, Input) end),
    top(tl, [Input], from_remote, 3, ?LINE + 3, Trace).

from_remote(Module, Function, Input) ->
    Module:Function(Input).

capture(Reason, F) ->
    try F() of
        Value -> error({expected_exception, Reason, Value})
    catch error:Reason:Trace -> Trace
    end.

top(Bif, Args, Caller, Arity, Line, Trace) ->
    [{erlang, Bif, Args, _}, {?MODULE, Caller, Arity, Info}] = lists:sublist(Trace, 2),
    {line, Line} = lists:keyfind(line, 1, Info),
    io:format("erlang:~w ~w, then ~w/~w line ~w~n", [Bif, Args, Caller, Arity, Line]),
    ok.

%% EXPECT: tail_apply_badarg_stacktrace_ok
%% Rejecting tail apply/3 operands before dispatch must identify apply and the
%% original operands, followed by the Erlang call site and line, as on BEAM.
-module(tail_apply_badarg_stacktrace).
-export([test/0, from_nested/3]).

test() ->
    ok = check_apply_operands(),
    ok = check_nested(),
    ok = check_remote(),
    io:format("tail_apply_badarg_stacktrace_ok~n"),
    ok.

check_apply_operands() ->
    Cases = [
        {erlang, hd, not_a_list},
        {{module, erlang}, hd, [[payload]]},
        {erlang, {function, hd}, [[payload]]},
        {erlang, apply, [erlang, hd | {tail, bad}]}
    ],
    [ok = check_tail(M, F, Args) || {M, F, Args} <- Cases],
    ok.

check_tail(M, F, Args) ->
    Trace = capture(fun() -> from_tail(M, F, Args) end),
    top([M, F, Args], from_tail, ?LINE + 4, Trace).

from_tail(M, F, Args) ->
    Module = identity(M),
    erlang:apply(Module, F, Args).

check_nested() ->
    Args = [[<<"payload">>] | {tail, bad}],
    {Pid, Ref} = spawn_monitor(?MODULE, from_nested, [erlang, hd, Args]),
    Line = ?LINE + 8,
    receive
        {'DOWN', Ref, process, Pid, {badarg, Trace}} ->
            top([erlang, hd, Args], from_nested, Line, Trace)
    after 5000 -> error(missing_down)
    end.

from_nested(M, F, Args) ->
    apply(erlang, apply, [M, F, Args]).

check_remote() ->
    M = {module, erlang},
    Input = [payload],
    Trace = capture(fun() -> from_remote(M, hd, Input) end),
    top([M, hd, [Input]], from_remote, ?LINE + 3, Trace).

from_remote(M, F, Input) ->
    M:F(Input).

identity(Value) -> Value.

capture(Call) ->
    try Call() of
        Value -> error({expected_badarg, Value})
    catch error:badarg:Trace -> Trace
    end.

top(Operands, Caller, Line, Trace) ->
    [{erlang, apply, Operands, _}, {?MODULE, Caller, 3, Info} | _] = Trace,
    {line, Line} = lists:keyfind(line, 1, Info),
    io:format("erlang:apply ~w, then ~w/3 line ~w~n", [Operands, Caller, Line]),
    ok.

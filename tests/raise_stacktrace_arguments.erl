%% EXPECT: raise_stacktrace_arguments_ok
%% raise/3 must keep the argument lists in its supplied frames.
-module(raise_stacktrace_arguments).
-export([test/0, relay/1]).

test() ->
    External = [{example, failing, [<<"arg">>], []}],
    External = reraise(error, External),
    io:format("external: ~w~n", [External]),

    Captured = capture_bif(),
    [Bif | _] = Captured,
    {erlang, hd, [<<"request">>], _} = Bif,
    Mixed = [
        {example, dispatch, 2, [{line, 12}]},
        Bif,
        {example, decode, [{packet, <<"body">>}], [{line, 8}]},
        {example, close, []}
    ],
    [
        {example, dispatch, 2, [{line, 12}]},
        {erlang, hd, [<<"request">>], _},
        {example, decode, [{packet, <<"body">>}], [{line, 8}]},
        {example, close, [], []}
    ] = Observed = reraise(throw, Mixed),
    io:format("mixed: ~w~n", [frame_fields(Observed)]),

    Improper = [{example, decode, [<<"body">> | missing_tail], []}],
    Improper = reraise(exit, Improper),
    io:format("improper: ~w~n", [Improper]),

    {Pid, Ref} = spawn_monitor(?MODULE, relay, [Captured]),
    receive
        {'DOWN', Ref, process, Pid, {rethrow, Relayed}} ->
            Fields = frame_fields(Captured),
            Fields = frame_fields(Relayed),
            io:format("monitored first frame: ~w~n", [hd(Fields)])
    after 5000 -> error(missing_down)
    end,
    io:format("raise_stacktrace_arguments_ok~n"),
    ok.

reraise(Class, Trace) ->
    try erlang:raise(Class, rethrow, Trace) of
        Value -> error({expected_raise, Value})
    catch Class:rethrow:Observed -> Observed
    end.

relay(Trace) -> erlang:raise(error, rethrow, Trace).

capture_bif() ->
    try from_hd(<<"request">>) of
        Value -> error({expected_badarg, Value})
    catch error:badarg:Trace -> Trace
    end.

from_hd(Input) -> apply(erlang, hd, [Input]).

frame_fields(Trace) -> [{M, F, Args} || {M, F, Args, _} <- Trace].

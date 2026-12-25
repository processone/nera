%% EXPECT: otp_form_is_record_ok
%% is_record/2 and is_record/3 in bodies and guards, local and erlang: calls.
-module(otp_form_is_record).
-export([test/0]).

-record(pair, {a, b}).
-record(unit, {}).

classify(T) when is_record(T, pair) -> pair;
classify(T) when is_record(T, unit); is_record(T, pair, 3) -> unit_or_sized;
classify(_) -> other.

sized(T) when is_record(T, pair, 3) -> yes;
sized(_) -> no.

in_body(T) -> {is_record(T, pair), is_record(T, unit), erlang:is_record(T, pair)}.

side_effect(Pid) ->
    Pid ! once,
    {pair, 1, 2}.

test() ->
    pair = classify(#pair{a = 1, b = 2}),
    unit_or_sized = classify({unit}),
    other = classify({pair, 1}),
    other = classify(not_a_tuple),
    yes = sized({pair, x, y}),
    no = sized({pair, x}),
    {true, false, true} = in_body({pair, 1, 2}),
    {false, true, false} = in_body({unit}),
    {false, false, false} = in_body([]),
    true = is_record({pair, 1, 2}, pair, 3),
    false = is_record({pair, 1, 2}, pair, 2),
    G = fun(T) when is_record(T, pair) -> ok; (_) -> no end,
    ok = G({pair, 1, 2}),
    no = G({pair, 1}),
    %% The tested term is evaluated once in a body.
    true = is_record(side_effect(self()), pair),
    receive once -> ok end,
    receive once -> error(evaluated_twice) after 0 -> ok end,
    io:format("otp_form_is_record_ok~n"),
    ok.

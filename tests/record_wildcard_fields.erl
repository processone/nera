-module(record_wildcard_fields).
-export([test/0]).

-record(packet, {id, flags = none, options, '_' = named}).
-record(pair, {left, right}).

%% EXPECT: record_wildcard_fields_ok

test() ->
    % OTP evaluates the fallback once per omitted field, in definition order.
    put(next, 0),
    {packet, 7, 1, 2, 3} = #packet{_ = next(), id = 7},
    3 = erase(next),
    {packet, 7, none, undefined, provided} = #packet{id = 7, '_' = provided},

    % A wildcard pattern repeats the pattern for each omitted field.
    {matched, []} = same_fields(#packet{id = 7, _ = []}),
    different = same_fields(#packet{id = 7, flags = [], options = [], '_' = provided}),

    % When every field is named, OTP still accepts a wildcard in a construction
    % and never evaluates it, as in the match specification heads ejabberd builds.
    {pair, '$1', 2} = #pair{left = '$1', right = 2, _ = '_'},
    {pair, 1, 2} = #pair{left = 1, right = 2, _ = self() ! evaluated},
    not_evaluated = receive evaluated -> evaluated after 0 -> not_evaluated end,
    yes = one_two(#pair{left = 1, right = 2}),
    io:format("record_wildcard_fields_ok~n"),
    ok.

next() ->
    Next = get(next) + 1,
    put(next, Next),
    Next.

same_fields(#packet{id = 7, _ = Value}) -> {matched, Value};
same_fields(_) -> different.

one_two(Pair) when Pair =:= #pair{left = 1, right = 2, _ = 3} -> yes;
one_two(_) -> no.

-module(record_wildcard_fields).
-export([test/0]).

-record(packet, {id, flags = none, options, '_' = named}).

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
    io:format("record_wildcard_fields_ok~n"),
    ok.

next() ->
    Next = get(next) + 1,
    put(next, Next),
    Next.

same_fields(#packet{id = 7, _ = Value}) -> {matched, Value};
same_fields(_) -> different.

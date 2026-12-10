-module(record_update_order).
-export([test/0]).

-record(point, {x = 0, y = 0, z = 9}).

%% OTP 29 evaluates update values in written order before evaluating the base.
test() ->
    Point = #point{},
    check(definition_order, {{ok, {point, 3, 5, 9}}, [x, y, base]},
          fun() -> (trace(base, Point))#point{x = trace(x, 3), y = trace(y, 5)} end),
    check(reverse_order, {{ok, {point, 3, 5, 9}}, [y, x, base]},
          fun() -> (trace(base, Point))#point{y = trace(y, 5), x = trace(x, 3)} end),
    check(field_error_wins, {{error, y}, [y]},
          fun() -> (fail(base))#point{y = fail(y), x = fail(x)} end),
    check(base_error_last, {{error, base}, [y, x, base]},
          fun() -> (fail(base))#point{y = trace(y, 5), x = trace(x, 3)} end),
    check(base_match_last, {{error, {badmatch, 6}}, [x, base]},
          fun() -> update_with_match(Point, small) end),
    ok.

update_with_match(Point, Size) ->
    (begin _X = trace(base, 6), Point end)#point{
        x = case Size of
            small -> _X = trace(x, 3);
            large -> _X = trace(x, 12)
        end
    }.

check(Name, Expected, Update) ->
    put(update_trace, []),
    Result = try {ok, Update()} catch error:Reason -> {error, Reason} end,
    Actual = {Result, lists:reverse(erase(update_trace))},
    io:format("~p: ~w~n", [Name, Actual]),
    Expected = Actual,
    ok.

trace(Step, Value) ->
    put(update_trace, [Step | get(update_trace)]),
    Value.

fail(Step) ->
    erlang:error(trace(Step, Step)).

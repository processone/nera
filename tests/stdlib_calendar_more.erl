%% EXPECT: ok
%% calendar day, time, local time and RFC 3339 functions match OTP 29.
%% Expected values were recorded from Erlang/OTP 29 running the same expressions.
-module(stdlib_calendar_more).
-export([test/0]).

test() ->
    Bad = [{N, run(F), Expected} || {N, F, Expected} <- cases(), run(F) =/= Expected],
    case Bad of
        [] -> io:format("ok~n");
        _ -> io:format("mismatches: ~p~n", [Bad]), erlang:error(mismatch)
    end.

run(F) ->
    try {ok, F()} catch Class:Reason -> {error, tag(Class, Reason)} end.

%% Only the exception class and an atom reason are compared; other reasons collapse to their class.
tag(Class, Reason) when is_atom(Reason) -> {Class, Reason};
tag(Class, {Tag, _}) when is_atom(Tag) -> {Class, Tag};
tag(Class, _) -> Class.

cases() ->
    [{1, fun() -> calendar:date_to_gregorian_days({2000, 1, 1}) end, {ok,730485}},
     {2, fun() -> calendar:date_to_gregorian_days(1970, 1, 1) end, {ok,719528}},
     {3, fun() -> calendar:date_to_gregorian_days({0, 1, 1}) end, {ok,0}},
     {4, fun() -> calendar:date_to_gregorian_days({2023, 2, 30}) end, {ok,738946}},
     {5, fun() -> calendar:gregorian_days_to_date(730485) end, {ok,{2000,1,1}}},
     {6, fun() -> calendar:gregorian_days_to_date(0) end, {ok,{0,1,1}}},
     {7, fun() -> calendar:gregorian_days_to_date(719528) end, {ok,{1970,1,1}}},
     {8, fun() -> calendar:is_leap_year(2000) end, {ok,true}},
     {9, fun() -> calendar:is_leap_year(1900) end, {ok,false}},
     {10, fun() -> calendar:is_leap_year(2024) end, {ok,true}},
     {11, fun() -> calendar:is_leap_year(2023) end, {ok,false}},
     {12, fun() -> calendar:last_day_of_the_month(2024, 2) end, {ok,29}},
     {13, fun() -> calendar:last_day_of_the_month(2023, 2) end, {ok,28}},
     {14, fun() -> calendar:last_day_of_the_month(2023, 4) end, {ok,30}},
     {15, fun() -> calendar:last_day_of_the_month(2023, 12) end, {ok,31}},
     {16, fun() -> calendar:last_day_of_the_month(2023, 13) end, {error,{error,function_clause}}},
     {17, fun() -> calendar:now_to_datetime({1700, 0, 0}) end, {ok,{{2023,11,14},{22,13,20}}}},
     {18, fun() -> calendar:now_to_universal_time({1000, 123456, 789}) end, {ok,{{2001,9,10},{12,4,16}}}},
     {19, fun() -> calendar:now_to_datetime({0, 0, 0}) end, {ok,{{1970,1,1},{0,0,0}}}},
     {20, fun() -> calendar:seconds_to_time(0) end, {ok,{0,0,0}}},
     {21, fun() -> calendar:seconds_to_time(3661) end, {ok,{1,1,1}}},
     {22, fun() -> calendar:seconds_to_time(86399) end, {ok,{23,59,59}}},
     {23, fun() -> calendar:seconds_to_time(86400) end, {error,{error,function_clause}}},
     {24, fun() -> calendar:seconds_to_daystime(0) end, {ok,{0,{0,0,0}}}},
     {25, fun() -> calendar:seconds_to_daystime(90061) end, {ok,{1,{1,1,1}}}},
     {26, fun() -> calendar:seconds_to_daystime(-1) end, {ok,{-1,{23,59,59}}}},
     {27, fun() -> calendar:seconds_to_daystime(-86400) end, {ok,{-1,{0,0,0}}}},
     {28, fun() -> calendar:system_time_to_rfc3339(0, [{offset, "Z"}]) end, {ok,"1970-01-01T00:00:00Z"}},
     {29, fun() -> calendar:system_time_to_rfc3339(1700000000, [{offset, "Z"}]) end, {ok,"2023-11-14T22:13:20Z"}},
     {30, fun() -> calendar:system_time_to_rfc3339(1700000000, [{offset, "+02:00"}]) end, {ok,"2023-11-15T00:13:20+02:00"}},
     {31, fun() -> calendar:system_time_to_rfc3339(1700000000, [{offset, "-05:30"}]) end, {ok,"2023-11-14T16:43:20-05:30"}},
     {32, fun() -> calendar:system_time_to_rfc3339(1700000000123, [{unit, millisecond}, {offset, "Z"}]) end, {ok,"2023-11-14T22:13:20.123Z"}},
     {33, fun() -> calendar:system_time_to_rfc3339(1700000000123456, [{unit, microsecond}, {offset, "+01:00"}]) end, {ok,"2023-11-14T23:13:20.123456+01:00"}},
     {34, fun() -> calendar:system_time_to_rfc3339(1700000000123456789, [{unit, nanosecond}, {offset, "Z"}]) end, {ok,"2023-11-14T22:13:20.123456789Z"}},
     {35, fun() -> calendar:system_time_to_rfc3339(1700000000, [{offset, "Z"}, {time_designator, $\s}]) end, {ok,"2023-11-14 22:13:20Z"}},
     {36, fun() -> calendar:system_time_to_rfc3339(1700000000, [{offset, "Z"}, {return, binary}]) end, {ok,<<"2023-11-14T22:13:20Z">>}},
     {37, fun() -> calendar:system_time_to_rfc3339(1700000000, [{offset, 3600}]) end, {ok,"2023-11-14T23:13:20+01:00"}},
     {38, fun() -> calendar:system_time_to_rfc3339(-1, [{offset, "Z"}]) end, {ok,"1969-12-31T23:59:59Z"}},
     {39, fun() -> calendar:system_time_to_rfc3339(1700000000, [{offset, "z"}]) end, {ok,"2023-11-14T22:13:20z"}},
     {40, fun() -> begin L = calendar:local_time(), U = calendar:universal_time(), {is_tuple(L), abs(calendar:datetime_to_gregorian_seconds(L) - calendar:datetime_to_gregorian_seconds(U)) < 86400 * 2} end end, {ok,{true,true}}},
     {41, fun() -> begin DT = {{2024, 6, 15}, {12, 0, 0}}, L = calendar:universal_time_to_local_time(DT), [DT] =:= calendar:local_time_to_universal_time_dst(L) end end, {ok,true}},
     {42, fun() -> begin L = calendar:now_to_local_time({1700, 0, 0}), U = calendar:now_to_universal_time({1700, 0, 0}), abs(calendar:datetime_to_gregorian_seconds(L) - calendar:datetime_to_gregorian_seconds(U)) =< 86400 end end, {ok,true}}
    ].

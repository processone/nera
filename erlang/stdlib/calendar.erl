%% Project-owned proleptic Gregorian arithmetic, including astronomical year 0.
%% No OTP implementation is vendored. A 400-year cycle has 146097 days.
-module(calendar).
-export([universal_time/0, day_of_the_week/1, datetime_to_gregorian_seconds/1,
         gregorian_seconds_to_datetime/1, valid_date/1,
         system_time_to_universal_time/2, universal_time_to_system_time/1]).
-export([date_to_gregorian_days/1, date_to_gregorian_days/3,
         gregorian_days_to_date/1, is_leap_year/1, last_day_of_the_month/2,
         local_time/0, local_time_to_universal_time_dst/1,
         universal_time_to_local_time/1,
         now_to_datetime/1, now_to_local_time/1, now_to_universal_time/1,
         seconds_to_daystime/1, seconds_to_time/1,
         system_time_to_rfc3339/1, system_time_to_rfc3339/2]).

-define(SECONDS_FROM_0_TO_1970, 62167219200).

universal_time() ->
    erlang:universaltime().

%% As OTP: a date that is not a tuple of three integers has no matching
%% clause and raises function_clause.
valid_date({Y, M, D}) when is_integer(Y), is_integer(M), is_integer(D) ->
    M > 0 andalso M < 13 andalso D > 0 andalso D =< month_length(Y, M).

%% Floors toward negative infinity, as erlang:convert_time_unit/3 does.
system_time_to_universal_time(Time, Unit) when is_integer(Time) ->
    Secs = floor_div(Time, units_per_second(Unit)),
    gregorian_seconds_to_datetime(Secs + ?SECONDS_FROM_0_TO_1970);
system_time_to_universal_time(_, _) ->
    erlang:error(badarg).

universal_time_to_system_time(DateTime) ->
    datetime_to_gregorian_seconds(DateTime) - ?SECONDS_FROM_0_TO_1970.

units_per_second(second) -> 1;
units_per_second(millisecond) -> 1000;
units_per_second(microsecond) -> 1000000;
units_per_second(nanosecond) -> 1000000000;
units_per_second(native) -> 1000000000;
units_per_second(N) when is_integer(N), N > 0 -> N;
units_per_second(_) -> erlang:error(badarg).

day_of_the_week(Date) ->
    mod(days(Date)+5, 7)+1.

datetime_to_gregorian_seconds({Date, {H,M,S}})
        when is_integer(H), H >= 0, H < 24,
             is_integer(M), M >= 0, M < 60,
             is_integer(S), S >= 0, S < 60 ->
    days(Date)*86400 + H*3600 + M*60 + S.

gregorian_seconds_to_datetime(Seconds) ->
    Day = floor_div(Seconds, 86400),
    Time = Seconds - Day*86400,
    Era = floor_div(Day, 146097),
    BaseYear = Era*400,
    Year = find_year(Day, BaseYear, BaseYear+400),
    Date = find_month(Year, Day-year_start(Year), 1),
    {Date, {Time div 3600, (Time rem 3600) div 60, Time rem 60}}.

%% Normalize months arithmetically; positive days can overflow the month,
%% as with the OTP 29 conversion routines (these are not date validators).
days({Year,Month,Day}) when is_integer(Day), Day > 0 ->
    Shift = floor_div(Month-1, 12),
    Y = Year+Shift,
    M = Month-Shift*12,
    year_start(Y) + month_start(Y, M, 1, 0) + Day-1.

year_start(Y) ->
    365*Y + floor_div(Y+3,4) - floor_div(Y+99,100) + floor_div(Y+399,400).

month_start(_, M, M, Acc) -> Acc;
month_start(Y, M, Current, Acc) ->
    month_start(Y, M, Current+1, Acc+month_length(Y,Current)).

find_year(_, Low, High) when High-Low =:= 1 -> Low;
find_year(Day, Low, High) ->
    Mid = floor_div(Low+High, 2),
    case year_start(Mid) =< Day of
        true -> find_year(Day, Mid, High);
        false -> find_year(Day, Low, Mid)
    end.

find_month(Y, Day, M) ->
    Length = month_length(Y,M),
    case Day < Length of
        true -> {Y,M,Day+1};
        false -> find_month(Y,Day-Length,M+1)
    end.

month_length(Y,2) ->
    case Y rem 4 =:= 0 andalso (Y rem 100 =/= 0 orelse Y rem 400 =:= 0) of
        true -> 29;
        false -> 28
    end;
month_length(_,M) when M =:= 4; M =:= 6; M =:= 9; M =:= 11 -> 30;
month_length(_,_) -> 31.

%% Erlang div truncates toward zero; calendar eras need mathematical floor.
floor_div(A,B) ->
    Q = A div B,
    case A rem B < 0 of true -> Q-1; false -> Q end.
mod(A,B) -> A-floor_div(A,B)*B.

date_to_gregorian_days({Y, M, D}) -> date_to_gregorian_days(Y, M, D).
%% As in OTP, a day past the end of the month rolls into the next one.
date_to_gregorian_days(Y, M, D) when is_integer(Y), is_integer(M), is_integer(D) ->
    days({Y, M, D}).

gregorian_days_to_date(Days) when is_integer(Days) ->
    {Date, _} = gregorian_seconds_to_datetime(Days * 86400),
    Date.

is_leap_year(Y) when is_integer(Y), Y >= 0 -> month_length(Y, 2) =:= 29.

last_day_of_the_month(Y, M) when is_integer(Y), Y >= 0, is_integer(M), M >= 1, M =< 12 ->
    month_length(Y, M).

now_to_universal_time({MegaSecs, Secs, _}) when is_integer(MegaSecs), is_integer(Secs) ->
    system_time_to_universal_time(MegaSecs * 1000000 + Secs, second).
now_to_datetime(Now) -> now_to_universal_time(Now).
now_to_local_time(Now) -> universal_time_to_local_time(now_to_universal_time(Now)).

seconds_to_time(Secs) when is_integer(Secs), Secs >= 0, Secs < 86400 ->
    {Secs div 3600, (Secs rem 3600) div 60, Secs rem 60}.

seconds_to_daystime(Secs) when is_integer(Secs) ->
    Days = floor_div(Secs, 86400),
    {Days, seconds_to_time(Secs - Days * 86400)}.

%% Local time is UTC plus the zone offset in force at that instant, which the
%% runtime reads from the platform's time zone database.
local_offset(UnixSecs) -> nera_internal:local_utc_offset(UnixSecs).

universal_time_to_local_time(DateTime) ->
    Unix = universal_time_to_system_time(DateTime),
    gregorian_seconds_to_datetime(datetime_to_gregorian_seconds(DateTime)
                                  + local_offset(Unix)).

local_time() -> universal_time_to_local_time(universal_time()).

%% [] when the local time does not exist (spring forward), one universal
%% time normally, and [DstTime, StandardTime] when it happens twice.
local_time_to_universal_time_dst(Local) ->
    LocalSecs = datetime_to_gregorian_seconds(Local) - ?SECONDS_FROM_0_TO_1970,
    Offsets = lists:usort([local_offset(LocalSecs - 86400), local_offset(LocalSecs + 86400),
                           local_offset(LocalSecs)]),
    Valid = [Utc || Off <- lists:reverse(Offsets),
                    Utc <- [LocalSecs - Off],
                    Utc + local_offset(Utc) =:= LocalSecs],
    [gregorian_seconds_to_datetime(U + ?SECONDS_FROM_0_TO_1970) || U <- Valid].

system_time_to_rfc3339(Time) -> system_time_to_rfc3339(Time, []).

%% Options: {unit, Unit}, {offset, "Z" | "+hh:mm" | Seconds-in-unit},
%% {time_designator, Char}, {return, list | binary}. Without an offset the
%% local zone is used, as in OTP.
system_time_to_rfc3339(Time, Options) when is_integer(Time), is_list(Options) ->
    Unit = proplists:get_value(unit, Options, second),
    Designator = proplists:get_value(time_designator, Options, $T),
    PerSec = units_per_second(Unit),
    OffsetSecs = case proplists:get_value(offset, Options, "") of
                     "" -> local_offset(floor_div(Time, PerSec));
                     "Z" -> 0;
                     "z" -> 0;
                     [Sign, H1, H2, $:, M1, M2] when Sign =:= $+; Sign =:= $- ->
                         Mag = ((H1 - $0) * 10 + H2 - $0) * 3600 + ((M1 - $0) * 10 + M2 - $0) * 60,
                         case Sign of $+ -> Mag; $- -> -Mag end;
                     N when is_integer(N) -> floor_div(N, PerSec)
                 end,
    Secs = floor_div(Time, PerSec),
    {{Y, Mo, D}, {H, Mi, S}} = system_time_to_universal_time(Secs + OffsetSecs, second),
    Frac = case PerSec of
               1 -> "";
               _ -> Digits = length(integer_to_list(PerSec)) - 1,
                    [$. | pad(Time - Secs * PerSec, Digits)]
           end,
    Zone = case proplists:get_value(offset, Options, "") of
               [Z] when Z =:= $Z; Z =:= $z -> [Z];
               _ -> zone(OffsetSecs)
           end,
    Out = lists:flatten([pad(Y, 4), $-, pad(Mo, 2), $-, pad(D, 2), Designator,
                         pad(H, 2), $:, pad(Mi, 2), $:, pad(S, 2), Frac, Zone]),
    case proplists:get_value(return, Options, list) of
        binary -> list_to_binary(Out);
        list -> Out
    end.

pad(N, Width) ->
    Digits = integer_to_list(N),
    lists:duplicate(max(0, Width - length(Digits)), $0) ++ Digits.

zone(OffsetSecs) ->
    Sign = case OffsetSecs < 0 of true -> $-; false -> $+ end,
    Abs = abs(OffsetSecs),
    [Sign | pad(Abs div 3600, 2)] ++ [$: | pad((Abs rem 3600) div 60, 2)].

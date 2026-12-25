%% EXPECT: logger_formatter_time_ok
%% Regression: logger_formatter prints the event time as RFC 3339 with the
%% configured offset, designator and template fields. Local time follows the
%% TZ of the run: scripts/test-logger.py runs this module on BEAM and natively
%% under one TZ and compares what it prints, including the winter and summer
%% local offsets.
-module(logger_formatter_time).
-export([test/0]).

-define(WINTER, 1798235774442344).   % 2026-12-25 21:56:14.442344 UTC
-define(SUMMER, 1782900000000001).   % 2026-07-01 10:00:00.000001 UTC

test() ->
    "2026-12-25T21:56:14.442344Z" = at(?WINTER, #{time_offset => "Z"}),
    "2026-12-25T21:56:14.442344+00:00" = at(?WINTER, #{time_offset => 0}),
    "2026-12-25T23:56:14.442344+02:00" = at(?WINTER, #{time_offset => "+02:00"}),
    "2026-12-25T16:26:14.442344-05:30" = at(?WINTER, #{time_offset => "-05:30"}),
    "2026-12-25T23:56:14.442344+02:00" = at(?WINTER, #{time_offset => 7200000000}),
    "2026-12-25 21:56:14.442344Z" = at(?WINTER, #{time_offset => "Z", time_designator => $\s}),
    "2026-07-01T10:00:00.000001Z" = at(?SUMMER, #{time_offset => "Z"}),
    io:format("winter local: ~s~n", [at(?WINTER, #{})]),
    io:format("summer local: ~s~n", [at(?SUMMER, #{})]),
    Event = #{level => notice, msg => {"~p ~s", [{a, b}, "text"]},
              meta => #{time => ?WINTER, mfa => {m, f, 2}, line => 7, id => 12, tag => some_tag,
                        list => "string", other => [1, 2, 3], term => {x, y}}},
    Full = #{template => [level, "|", mfa, "|", line, "|", id, "|", tag, "|", list, "|",
                          other, "|", term, "|", msg],
             time_offset => "Z"},
    io:format("~s~n", [logger_formatter:format(Event, Full)]),
    io:format("~s~n", [logger_formatter:format(Event, Full#{single_line => false})]),
    io:format("logger_formatter_time_ok~n").

at(Time, Config) ->
    Event = #{level => info, msg => {string, "x"}, meta => #{time => Time}},
    lists:flatten(logger_formatter:format(Event, Config#{template => [time]})).

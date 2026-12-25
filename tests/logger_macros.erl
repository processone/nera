%% MODULES: _logger_capture.erl
%% EXPECT: logger_macros_ok
%% Regression: the ?LOG_* macros of kernel/include/logger.hrl log at their
%% level with their location, honour the primary level, and take a format with
%% arguments, a report, a string or metadata. Expected values were read from
%% OTP 29; scripts/test-logger.py runs the same module on both.
-module(logger_macros).
-export([test/0]).
-include_lib("kernel/include/logger.hrl").

test() ->
    ok = logger_capture:install(),
    ok = logger:set_primary_config(level, all),
    levels(),
    shapes(),
    ok = logger:set_primary_config(level, notice),
    primary_level(),
    ok = logger:set_primary_config(level, none),
    ?LOG_EMERGENCY("never"),
    [] = logger_capture:collect(),
    io:format("logger_macros_ok~n").

levels() ->
    ?LOG_EMERGENCY("e"),
    ?LOG_ALERT("a"),
    ?LOG_CRITICAL("c"),
    ?LOG_ERROR("er"),
    ?LOG_WARNING("w"),
    ?LOG_NOTICE("n"),
    ?LOG_INFO("i"),
    ?LOG_DEBUG("d"),
    ?LOG(error, "generic"),
    Levels = [{L, M} || #{level := L, msg := {string, M}} <- logger_capture:collect()],
    [{emergency, "e"}, {alert, "a"}, {critical, "c"}, {error, "er"},
     {warning, "w"}, {notice, "n"}, {info, "i"}, {debug, "d"},
     {error, "generic"}] = Levels.

shapes() ->
    ?LOG_ERROR("fmt ~p ~s", [{a, 1}, "str"]),
    ?LOG_WARNING(#{a => 1}),
    ?LOG_NOTICE([{b, 2}]),
    ?LOG_INFO("with meta", #{m => 1}),
    ?LOG_INFO("fmt ~p", [x], #{m => 2}),
    ?LOG(debug, #{r => 1}, #{m => 3}),
    [#{level := error, msg := {"fmt ~p ~s", [{a, 1}, "str"]},
       meta := #{mfa := {logger_macros, shapes, 0}, line := L1}},
     #{level := warning, msg := {report, #{a := 1}}},
     #{level := notice, msg := {report, [{b, 2}]}},
     #{level := info, msg := {string, "with meta"}, meta := #{m := 1}},
     #{level := info, msg := {"fmt ~p", [x]}, meta := #{m := 2}},
     #{level := debug, msg := {report, #{r := 1}}, meta := #{m := 3}}] =
        logger_capture:collect(),
    true = is_integer(L1) andalso L1 > 0.

primary_level() ->
    ?LOG_NOTICE("shown"),
    ?LOG_INFO("hidden"),
    ?LOG_DEBUG("hidden too"),
    true = logger:allow(warning, ?MODULE),
    false = logger:allow(info, ?MODULE),
    [#{level := notice, msg := {string, "shown"}}] = logger_capture:collect().

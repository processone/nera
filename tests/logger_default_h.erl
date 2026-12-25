%% EXPECT: logger_default_h_ok
%% Regression: the default handler prints events through logger_formatter in
%% OTP's single-line form: reports as "key: value, ...", newlines folded into
%% ", ", format errors reported in place, domain filters keeping SASL-style
%% events away, and error_logger calls forwarded as logger events. Every line
%% below is the output of OTP 29 for the same call, compared byte for byte by
%% scripts/test-logger.py; the template leaves out the timestamp. Reports with
%% more than one key are lists, since a BEAM map lists its atom keys in the
%% order the atoms were created.
-module(logger_default_h).
-export([test/0]).
-include_lib("kernel/include/logger.hrl").

test() ->
    ok = logger:set_primary_config(level, info),
    ok = set_formatter(#{template => [level, ": ", msg, "\n"]}),
    messages(),
    error_logger_calls(),
    domains(),
    depth_and_size(),
    templates(),
    ok = set_formatter(#{template => [level, ":", {pid, ["PID"], ["NOPID"]}, "\n"]}),
    ?LOG_ERROR("pid key"),
    sync(),
    ok = logger:set_primary_config(level, notice),
    ?LOG_INFO("below the primary level"),
    sync(),
    io:format("logger_default_h_ok~n").

messages() ->
    ?LOG_ERROR("hello ~p", [world]),
    ?LOG_WARNING(#{a => 1}),
    ?LOG_WARNING([{a, 1}, {b, "s"}]),
    ?LOG_NOTICE([{a, 1}, {b, [1, 2, 3]}, other]),
    ?LOG_NOTICE([{a, 1}, {b, "text"}]),
    ?LOG_INFO("multi~nline ~w ~p", [ok, #{k => [1, 2, 3]}]),
    ?LOG_INFO("trailing newline~n"),
    ?LOG_INFO("  padded  "),
    ?LOG_INFO(["io", $l, <<"ist">>]),
    ?LOG_ERROR("bad ~p", []),
    ?LOG_ERROR("bad directive ~Q", [x]),
    logger:error("no ~p arguments"),
    ?LOG_ERROR(fun(X) -> {"lazy ~p", [X]} end, 42),
    ?LOG_ERROR(fun(_) -> ignore end, 42),
    ?LOG_ERROR(#{a => 1}, #{report_cb => fun(R) -> {"callback ~p", [R]} end}),
    ?LOG_ERROR(#{a => 1}, #{report_cb => fun(_) -> wrong end}),
    ?LOG_DEBUG("not shown at info"),
    ?LOG_ERROR("list ~p", [lists:seq(1, 40)]),
    ?LOG_ERROR([{str, "a string"}, {nested, #{deeper => [#{k => v}]}}]),
    sync().

error_logger_calls() ->
    error_logger:info_msg("info ~p~n", [x]),
    error_logger:warning_msg("warning ~p~n", [y]),
    error_logger:error_msg("error ~p~n", [z]),
    error_logger:error_msg("no args~n"),
    error_logger:format("format ~p~n", [1]),
    error_logger:error_msg("faulty ~p", []),
    error_logger:error_msg("faulty ~~ ~Q~n", [z]),
    error_logger:error_report([{a, 1}, {b, 2}]),
    error_logger:warning_report(#{c => 3}),
    error_logger:info_report("a string report"),
    error_logger:error_report(my_type, [{only, other_handlers}]),
    sync().

domains() ->
    ?LOG_ERROR("sasl event", #{domain => [otp, sasl]}),
    ?LOG_ERROR("otp event", #{domain => [otp]}),
    ?LOG_ERROR("other event", #{domain => [mine]}),
    ?LOG_ERROR("no domain"),
    sync().

depth_and_size() ->
    ok = set_formatter(#{template => [level, ": ", msg, "\n"], depth => 5}),
    ?LOG_ERROR("deep ~p ~w", [[1, 2, 3, 4, 5, 6, 7, 8], {a, {b, {c, {d, {e, f}}}}}]),
    ?LOG_ERROR(#{key => lists:seq(1, 30)}),
    sync(),
    ok = set_formatter(#{template => [level, ": ", msg, "\n"], max_size => 30}),
    ?LOG_ERROR("a message that is longer than thirty characters"),
    sync(),
    ok = set_formatter(#{template => [level, ": ", msg, "\n"], single_line => false}),
    ?LOG_ERROR("two~nlines ~p", [#{a => 1}]),
    ?LOG_WARNING([{a, 1}, {b, 2}]),
    sync().

templates() ->
    ok = set_formatter(#{template => [mfa, ":", line, " ", level, "|", msg, "|", missing, "\n"]}),
    ?LOG_ERROR("located"),
    ok = set_formatter(#{template => [{custom, [custom, "=", level], ["none"]}, " ", msg, "\n"]}),
    ?LOG_ERROR("with custom", #{custom => tag}),
    ?LOG_ERROR("without custom"),
    ok = set_formatter(#{template => [[user, name], " ", level, " ", msg, "\n"]}),
    ?LOG_ERROR("nested key", #{user => #{name => "ann"}}),
    ?LOG_ERROR("missing nested key", #{user => #{}}),
    ok = set_formatter(#{template => ["[", level, "] ", msg, "\n"], time_offset => "Z"}),
    sync().

set_formatter(Config) ->
    logger:set_handler_config(default, formatter,
                              {logger_formatter, Config#{single_line => maps:get(single_line, Config, true)}}).

%% OTP's default handler writes from its own process; filesync/1 returns once
%% everything logged before it has been written.
sync() ->
    ok = logger_std_h:filesync(default).

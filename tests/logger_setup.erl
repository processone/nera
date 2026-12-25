%% MODULES: _logger_capture.erl
%% EXPECT: logger_setup_ok
%% Regression: logger's configuration API: handlers, primary and handler
%% configuration, module levels, filters and process metadata, with the
%% results and error tuples of OTP 29. scripts/test-logger.py runs this module
%% on BEAM as well.
-module(logger_setup).
-export([test/0]).
-include_lib("kernel/include/logger.hrl").

test() ->
    ok = logger_capture:install(),
    handlers(),
    primary_config(),
    module_levels(),
    filters(),
    process_metadata(),
    io:format("logger_setup_ok~n").

handlers() ->
    [capture] = logger:get_handler_ids(),
    {ok, #{id := capture, module := logger_capture, level := all,
           filter_default := log, filters := [],
           formatter := {logger_formatter, #{}}}} = logger:get_handler_config(capture),
    {error, {not_found, nope}} = logger:get_handler_config(nope),
    {error, {already_exist, capture}} =
        logger:add_handler(capture, logger_capture, #{config => #{to => self()}}),
    ok = logger:add_handler(second, logger_capture, #{level => error, config => #{to => self()}}),
    [capture, second] = logger:get_handler_ids(),
    [#{id := capture}, #{id := second}] = logger:get_handler_config(),
    ok = logger:set_primary_config(level, all),
    ?LOG_ERROR("to both"),
    ?LOG_INFO("to the first only"),
    [#{msg := {string, "to both"}}, #{msg := {string, "to both"}},
     #{msg := {string, "to the first only"}}] = received(),
    ok = logger:set_handler_config(second, level, none),
    ?LOG_ERROR("nobody on second"),
    [#{msg := {string, "nobody on second"}}] = received(),
    ok = logger:update_handler_config(second, #{level => debug, extra => 1}),
    {ok, #{level := debug, extra := 1}} = logger:get_handler_config(second),
    ok = logger:set_handler_config(second, #{level => info, config => #{to => self()}}),
    {ok, #{level := info} = Replaced} = logger:get_handler_config(second),
    false = maps:is_key(extra, Replaced),
    ok = logger:update_formatter_config(second, single_line, false),
    {ok, #{formatter := {logger_formatter, #{single_line := false}}}} =
        logger:get_handler_config(second),
    ok = logger:update_formatter_config(second, #{depth => 10}),
    {ok, #{formatter := {logger_formatter, #{single_line := false, depth := 10}}}} =
        logger:get_handler_config(second),
    {error, {not_found, nope}} = logger:set_handler_config(nope, level, all),
    {error, {not_found, nope}} = logger:update_handler_config(nope, #{level => all}),
    ok = logger:remove_handler(second),
    {error, {not_found, second}} = logger:remove_handler(second),
    [capture] = logger:get_handler_ids().

%% Everything the capture handler has received, oldest first.
received() ->
    logger_capture:collect().

primary_config() ->
    #{level := all, filters := [], filter_default := log, metadata := #{}} =
        logger:get_primary_config(),
    ok = logger:set_primary_config(level, warning),
    #{level := warning} = logger:get_primary_config(),
    ok = logger:set_primary_config(metadata, #{app => demo}),
    ?LOG_WARNING("with primary metadata"),
    [#{meta := #{app := demo}}] = received(),
    ok = logger:set_primary_config(#{level => debug}),
    #{level := debug, filters := [], filter_default := log, metadata := #{}} =
        logger:get_primary_config(),
    {error, _} = logger:set_primary_config(level, loud),
    {error, _} = logger:set_primary_config(filter_default, sometimes),
    #{level := debug} = logger:get_primary_config(),
    ok = logger:set_primary_config(level, all).

module_levels() ->
    [] = logger:get_module_level(),
    ok = logger:set_primary_config(level, error),
    ok = logger:set_module_level(?MODULE, debug),
    [{logger_setup, debug}] = logger:get_module_level(),
    [{logger_setup, debug}] = logger:get_module_level(?MODULE),
    true = logger:allow(debug, ?MODULE),
    false = logger:allow(debug, other_module),
    ?LOG_DEBUG("module level wins"),
    [#{msg := {string, "module level wins"}}] = received(),
    ok = logger:set_module_level([?MODULE, other_module], warning),
    [{logger_setup, warning}, {other_module, warning}] = logger:get_module_level(),
    false = logger:allow(info, ?MODULE),
    ok = logger:unset_module_level(other_module),
    [{logger_setup, warning}] = logger:get_module_level(),
    ok = logger:unset_module_level(),
    [] = logger:get_module_level(),
    {error, _} = logger:set_module_level(?MODULE, loud),
    ok = logger:set_primary_config(level, all).

filters() ->
    NoErrors = {fun logger_filters:level/2, {stop, eq, error}},
    ok = logger:add_primary_filter(no_errors, NoErrors),
    {error, {already_exist, no_errors}} = logger:add_primary_filter(no_errors, NoErrors),
    #{filters := [{no_errors, NoErrors}]} = logger:get_primary_config(),
    ?LOG_ERROR("stopped"),
    ?LOG_WARNING("passes"),
    [#{level := warning}] = received(),
    ok = logger:remove_primary_filter(no_errors),
    {error, {not_found, no_errors}} = logger:remove_primary_filter(no_errors),
    ok = logger:set_handler_config(capture, filter_default, stop),
    ok = logger:add_handler_filter(capture, only_domain,
                                   {fun logger_filters:domain/2, {log, equal, [demo]}}),
    ?LOG_ERROR("no domain", #{}),
    ?LOG_ERROR("in domain", #{domain => [demo]}),
    ?LOG_ERROR("other domain", #{domain => [demo, sub]}),
    [#{msg := {string, "in domain"}}] = received(),
    ok = logger:remove_handler_filter(capture, only_domain),
    {error, {not_found, only_domain}} = logger:remove_handler_filter(capture, only_domain),
    {error, {not_found, nope}} = logger:add_handler_filter(nope, f, NoErrors),
    ok = logger:set_handler_config(capture, filter_default, log),
    %% A filter that crashes is removed and ignored.
    ok = logger:add_primary_filter(bad, {fun(_, _) -> erlang:error(boom) end, x}),
    ?LOG_ERROR("through the failing filter"),
    [#{msg := {string, "through the failing filter"}}] = received(),
    #{filters := []} = logger:get_primary_config().

process_metadata() ->
    undefined = logger:get_process_metadata(),
    ok = logger:set_process_metadata(#{a => 1, b => 2}),
    #{a := 1, b := 2} = logger:get_process_metadata(),
    ok = logger:update_process_metadata(#{b => 3, c => 4}),
    #{a := 1, b := 3, c := 4} = logger:get_process_metadata(),
    ?LOG_ERROR("tagged", #{c => 5}),
    [#{meta := #{a := 1, b := 3, c := 5}}] = received(),
    ok = logger:unset_process_metadata(),
    undefined = logger:get_process_metadata(),
    ok = logger:update_process_metadata(#{d => 1}),
    #{d := 1} = logger:get_process_metadata(),
    ok = logger:set_process_metadata(#{}).

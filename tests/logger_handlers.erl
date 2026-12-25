%% MODULES: _logger_capture.erl
%% EXPECT: logger_handlers_ok
%% Regression: handler callbacks (adding_handler/1, removing_handler/1,
%% changing_config/3) run on configuration changes, a handler that crashes is
%% removed while the others still get the event, and message funs are
%% evaluated only for events that pass the level check. Results as on OTP 29.
-module(logger_handlers).
-export([test/0]).
-include_lib("kernel/include/logger.hrl").

test() ->
    ok = logger_capture:install(),
    ok = logger:set_primary_config(level, info),
    callbacks(),
    crashing_handler(),
    lazy_messages(),
    io:format("logger_handlers_ok~n").

callbacks() ->
    ok = logger:add_handler(watched, logger_capture, #{config => #{to => self()}}),
    [adding] = logger_capture:callbacks(),
    ok = logger:set_handler_config(watched, level, error),
    ok = logger:update_handler_config(watched, level, warning),
    [{changing, set}, {changing, update}] = logger_capture:callbacks(),
    ok = logger:remove_handler(watched),
    [removing] = logger_capture:callbacks(),
    {error, {handler_not_added, nope}} =
        logger:add_handler(rejected, logger_capture, #{config => #{reject => nope}}),
    [capture] = logger:get_handler_ids().

crashing_handler() ->
    ok = logger:add_handler(broken, logger_capture, #{config => #{to => self(), crash => true}}),
    [adding] = logger_capture:callbacks(),
    [broken, capture] = logger:get_handler_ids(),
    ?LOG_ERROR("first"),
    [capture] = logger:get_handler_ids(),
    [removing] = logger_capture:callbacks(),
    [#{msg := {string, "first"}}] = logger_capture:collect(),
    ?LOG_ERROR("second"),
    [#{msg := {string, "second"}}] = logger_capture:collect().

lazy_messages() ->
    Self = self(),
    Eval = fun(Tag) -> Self ! {evaluated, Tag}, {"lazy ~p", [Tag]} end,
    ?LOG_INFO(Eval, shown),
    ?LOG_DEBUG(Eval, hidden),
    receive {evaluated, shown} -> ok end,
    receive {evaluated, hidden} -> erlang:error(evaluated_hidden) after 0 -> ok end,
    [#{msg := {"lazy ~p", [shown]}}] = logger_capture:collect(),
    ?LOG_INFO(fun(_) -> {"with fun meta", #{from_fun => 1}} end, x),
    ?LOG_INFO(fun(_) -> erlang:error(oops) end, x),
    [WithMeta, Crashed] = logger_capture:collect(),
    #{msg := {string, "with fun meta"}, meta := #{from_fun := 1}} = WithMeta,
    #{msg := {"LAZY_FUN CRASH: ~tp; Reason: ~tp", [{_, x}, {error, oops}]}} = Crashed,
    ok.

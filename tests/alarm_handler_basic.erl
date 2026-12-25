%% EXPECT: alarm_handler_basic_ok
%% OTP parity for alarm_handler (NERA-716 part 6): set_alarm/1 and clear_alarm/1
%% on the alarm_handler event manager, read back with get_alarms/0. The manager
%% is started by the test, as SASL does on BEAM. The trace is the same on BEAM.
-module(alarm_handler_basic).
-export([test/0]).

test() ->
    %% BEAM already runs the manager with its handler; nera starts it on demand.
    _ = gen_event:start({local, alarm_handler}),
    case lists:member(alarm_handler, gen_event:which_handlers(alarm_handler)) of
        true -> ok;
        false -> ok = gen_event:add_handler(alarm_handler, alarm_handler, [])
    end,
    t(empty, alarm_handler:get_alarms()),
    t(set, alarm_handler:set_alarm({disk_full, "/var"})),
    t(set2, alarm_handler:set_alarm({cpu_hot, 91})),
    t(alarms, alarm_handler:get_alarms()),
    t(set_again, alarm_handler:set_alarm({disk_full, "/tmp"})),
    t(replaced, alarm_handler:get_alarms()),
    t(clear, alarm_handler:clear_alarm(cpu_hot)),
    t(after_clear, alarm_handler:get_alarms()),
    t(clear_missing, alarm_handler:clear_alarm(nothing)),
    t(handlers, gen_event:which_handlers(alarm_handler)),
    io:format("alarm_handler_basic_ok~n").

t(Tag, Value) -> io:format("~w: ~w~n", [Tag, Value]).

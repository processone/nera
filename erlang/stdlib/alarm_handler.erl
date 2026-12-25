%% Minimal alarm_handler implementation for nera.
%%
%% The SASL alarm handler: an event manager named alarm_handler holding a
%% handler that keeps the set alarms, and logs each alarm set or cleared.
%%
%% Supports: set_alarm/1, clear_alarm/1, get_alarms/0, add_alarm_handler/1,2,
%%           delete_alarm_handler/1.
%% Unlike OTP, the manager is started on first use, since nera has no SASL
%% application to start it.

-module(alarm_handler).
-export([set_alarm/1, clear_alarm/1, get_alarms/0,
         add_alarm_handler/1, add_alarm_handler/2,
         delete_alarm_handler/1]).
-export([init/1, handle_event/2, handle_call/2, handle_info/2, terminate/2]).

set_alarm(Alarm) ->
    ensure_manager(),
    gen_event:notify(alarm_handler, {set_alarm, Alarm}).

clear_alarm(AlarmId) ->
    ensure_manager(),
    gen_event:notify(alarm_handler, {clear_alarm, AlarmId}).

get_alarms() ->
    ensure_manager(),
    gen_event:call(alarm_handler, alarm_handler, get_alarms).

add_alarm_handler(Module) ->
    add_alarm_handler(Module, []).

add_alarm_handler(Module, Args) when is_atom(Module) ->
    ensure_manager(),
    gen_event:add_handler(alarm_handler, Module, Args).

delete_alarm_handler(Module) when is_atom(Module) ->
    ensure_manager(),
    gen_event:delete_handler(alarm_handler, Module, []).

%% The manager lives as long as the node, unlinked from the first caller.
ensure_manager() ->
    case whereis(alarm_handler) of
        undefined ->
            case gen_event:start({local, alarm_handler}) of
                {ok, _Pid} ->
                    gen_event:add_handler(alarm_handler, alarm_handler, []);
                {error, {already_started, _}} -> ok
            end,
            ok;
        _ -> ok
    end.

%% The built-in handler.
init(_Args) ->
    {ok, []}.

handle_event({set_alarm, Alarm}, Alarms) ->
    error_logger:info_msg("alarm_handler: ~p~n", [{set, Alarm}]),
    {ok, [Alarm | Alarms]};
handle_event({clear_alarm, AlarmId}, Alarms) ->
    error_logger:info_msg("alarm_handler: ~p~n", [{clear, AlarmId}]),
    {ok, lists:keydelete(AlarmId, 1, Alarms)};
handle_event(_, Alarms) ->
    {ok, Alarms}.

handle_call(get_alarms, Alarms) ->
    {ok, Alarms, Alarms};
handle_call(_Query, Alarms) ->
    {ok, {error, bad_query}, Alarms}.

handle_info(_, Alarms) ->
    {ok, Alarms}.

terminate(swap, Alarms) ->
    {alarm_handler, Alarms};
terminate(_, _) ->
    ok.

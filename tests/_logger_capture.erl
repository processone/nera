%% Helper for the logger regression tests: a logger handler that sends each
%% event to the process named in its handler config, and a collector.
-module(logger_capture).
-export([log/2, adding_handler/1, removing_handler/1, changing_config/3,
         install/0, install/1, collect/0, callbacks/0]).

log(_Event, #{config := #{crash := true}}) ->
    erlang:error(handler_crash);
log(Event, #{config := #{to := Pid}}) ->
    Pid ! {logged, Event},
    ok.

%% The optional handler callbacks report to the process in the config.
adding_handler(#{config := #{reject := Reason}}) ->
    {error, Reason};
adding_handler(#{config := #{to := Pid}} = Config) ->
    Pid ! {callback, adding},
    {ok, Config}.

removing_handler(#{config := #{to := Pid}}) ->
    Pid ! {callback, removing},
    ok.

changing_config(SetOrUpdate, _Old, #{config := #{to := Pid}} = New) ->
    Pid ! {callback, {changing, SetOrUpdate}},
    {ok, New}.

%% Replaces every handler with one capturing into the calling process.
install() ->
    install(#{}).

install(HandlerConfig) ->
    [ok = logger:remove_handler(Id) || Id <- logger:get_handler_ids()],
    ok = logger:add_handler(capture, ?MODULE,
                            HandlerConfig#{config => #{to => self()}}),
    [adding] = callbacks(),
    ok.

%% The events logged so far, with the variable metadata removed.
collect() ->
    collect([]).

collect(Acc) ->
    receive
        {logged, #{meta := Meta} = Event} ->
            collect([Event#{meta := maps:without([pid, gl, time, file], Meta)} | Acc])
    after 0 ->
            lists:reverse(Acc)
    end.

%% The handler callbacks run so far.
callbacks() ->
    callbacks([]).

callbacks(Acc) ->
    receive
        {callback, Callback} -> callbacks([Callback | Acc])
    after 0 ->
            lists:reverse(Acc)
    end.

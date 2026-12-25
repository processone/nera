%% Minimal gen_statem implementation for nera.
%%
%% Supports:
%% - start/3,4, start_link/3,4 with an optional {local, Name}
%% - call/2,3, cast/2, reply/1,2, stop/1,3
%% - callback modes state_functions and handle_event_function, with or
%%   without state_enter, given by callback_mode/0
%% - init/1 returning {ok, State, Data[, Actions]}, {stop, Reason}, ignore or
%%   {error, Reason}
%% - transitions next_state, keep_state, keep_state_and_data, repeat_state,
%%   repeat_state_and_data, stop and stop_and_reply
%% - actions reply, postpone, next_event, hibernate, and the event timeout
%%   (a time alone or {timeout, Time, Msg}), state_timeout and generic
%%   {{timeout, Name}, Time, Msg} timeouts, with infinity, cancel, update
%%   and {abs, Boolean} options
%% - terminate/3 (optional)
%% - the sys protocol: the state is {State, Data}
%%
%% Not supported: {global, _} and {via, _, _} names, change_callback_module,
%% push_callback_module, pop_callback_module, code_change, hibernate_after,
%% enter_loop, send_request, debug options.

-module(gen_statem).
-export([start/3, start/4, start_link/3, start_link/4,
         call/2, call/3, cast/2,
         reply/1, reply/2,
         stop/1, stop/3]).

-export([init_it/6, wake/1,
         system_continue/3, system_terminate/4,
         system_get_state/1, system_replace_state/2,
         format_status/2]).

-record(st, {parent, name, module, mode, enter = false,
             state, data,
             %% Events, newest first, that wait for a change of state.
             postponed = [],
             %% Timeout type => {TimerRef, Msg} for timeout, state_timeout
             %% and {timeout, Name}.
             timers = #{},
             %% Events to handle before any message: inserted and
             %% retried ones, in order.
             q = [],
             %% Zero timeouts {Type, TimerRef} to deliver before any message.
             t0q = [],
             hibernate = false}).

start(Mod, Args, Opts) -> start_it(nolink, none, Mod, Args, Opts).
start(Name, Mod, Args, Opts) -> start_it(nolink, Name, Mod, Args, Opts).
start_link(Mod, Args, Opts) -> start_it(link, none, Mod, Args, Opts).
start_link(Name, Mod, Args, Opts) -> start_it(link, Name, Mod, Args, Opts).

start_it(Link, MaybeName, Mod, Args, Opts) ->
    case whereis_name(MaybeName) of
        undefined ->
            Start = case Link of link -> start_link; nolink -> start end,
            proc_lib:Start(?MODULE, init_it, [Link, self(), MaybeName, Mod, Args, Opts]);
        Pid ->
            {error, {already_started, Pid}}
    end.

whereis_name(none) -> undefined;
whereis_name({local, Name}) -> whereis(Name).

init_it(Link, Starter, MaybeName, Mod, Args, _Opts) ->
    case register_name(MaybeName) of
        true ->
            %% A machine started without a link is its own parent, as in OTP.
            Parent = case Link of link -> Starter; nolink -> self() end,
            Name = case MaybeName of none -> self(); {local, N} -> N end,
            init_machine(Starter, Parent, Name, MaybeName, Mod, Args);
        {false, Pid} ->
            proc_lib:init_ack(Starter, {error, {already_started, Pid}}),
            exit(normal)
    end.

register_name(none) -> true;
register_name({local, Name}) ->
    try register(Name, self())
    catch error:badarg -> {false, whereis(Name)}
    end.

init_machine(Starter, Parent, Name, MaybeName, Mod, Args) ->
    case callback_init(Mod, Args) of
        {ok, {ok, State, Data}} ->
            start_machine(Starter, Parent, Name, Mod, State, Data, []);
        {ok, {ok, State, Data, Actions}} ->
            start_machine(Starter, Parent, Name, Mod, State, Data, Actions);
        {ok, {stop, Reason}} ->
            init_failed(Starter, MaybeName, {error, Reason}, Reason);
        {ok, {error, _} = Error} ->
            init_failed(Starter, MaybeName, Error, normal);
        {ok, ignore} ->
            init_failed(Starter, MaybeName, ignore, normal);
        {ok, Other} ->
            Reason = {bad_return_from_init, Other},
            init_failed(Starter, MaybeName, {error, Reason}, Reason);
        {'EXIT', Class, Reason, Stacktrace} ->
            unregister_name(MaybeName),
            erlang:raise(Class, Reason, Stacktrace)
    end.

callback_init(Mod, Args) ->
    try {ok, Mod:init(Args)}
    catch
        throw:Return -> {ok, Return};
        Class:Reason:Stacktrace -> {'EXIT', Class, Reason, Stacktrace}
    end.

init_failed(Starter, MaybeName, Answer, ExitReason) ->
    unregister_name(MaybeName),
    proc_lib:init_ack(Starter, Answer),
    exit(ExitReason).

unregister_name(none) -> ok;
unregister_name({local, Name}) ->
    try unregister(Name) catch error:badarg -> ok end,
    ok.

start_machine(Starter, Parent, Name, Mod, State, Data, Actions) ->
    case callback_mode(Mod) of
        {ok, Mode, Enter} ->
            proc_lib:init_ack(Starter, {ok, self()}),
            S = #st{parent = Parent, name = Name, module = Mod, mode = Mode,
                    enter = Enter, state = State, data = Data},
            %% The initial state counts as entered from itself.
            enter_state(S, Actions);
        {error, Reason} ->
            proc_lib:init_ack(Starter, {error, Reason}),
            exit(Reason)
    end.

callback_mode(Mod) ->
    try Mod:callback_mode() of
        Result -> check_callback_mode(Result)
    catch
        _:_ -> {error, {callback_mode, undef}}
    end.

check_callback_mode(Mode) when Mode =:= state_functions; Mode =:= handle_event_function ->
    {ok, Mode, false};
check_callback_mode(List) when is_list(List) ->
    Modes = [M || M <- List, M =:= state_functions orelse M =:= handle_event_function],
    Enter = lists:member(state_enter, List),
    case {Modes, length(List) - length(Modes) - case Enter of true -> 1; false -> 0 end} of
        {[Mode], 0} -> {ok, Mode, Enter};
        _ -> {error, {bad_callback_mode, List}}
    end;
check_callback_mode(Other) ->
    {error, {bad_callback_mode, Other}}.

%% --- the event loop ---

%% The initial state counts as entered from itself.
enter_state(S, Actions) ->
    case S#st.enter of
        true ->
            CbEvent = {enter, S#st.state},
            case run_callback(S, CbEvent) of
                {result, Result} ->
                    case parse_result(S, Result, false) of
                        {continue, _Kind, _State, NewData, EnterActions} ->
                            finish(S, none, CbEvent, S#st.state, NewData, Actions ++ EnterActions, true);
                        {stop, Reason, NewData, Replies} ->
                            send_replies(Replies),
                            terminate(exit, Reason, undefined, S#st{data = NewData}, CbEvent);
                        {bad, Reason} ->
                            terminate(error, Reason, undefined, S, CbEvent)
                    end;
                {crash, Class, Reason, Stack} ->
                    terminate(Class, Reason, Stack, S, CbEvent)
            end;
        false ->
            finish(S, none, {enter, S#st.state}, S#st.state, S#st.data, Actions, true)
    end.

loop(#st{q = [Event | Rest]} = S) ->
    handle_event(S#st{q = Rest}, Event);
loop(#st{t0q = [{Type, Ref} | T0Rest], timers = Timers} = S) ->
    case Timers of
        #{Type := {Ref, Msg}} ->
            handle_event(S#st{t0q = T0Rest, timers = maps:remove(Type, Timers)}, {Type, Msg});
        _ ->
            %% Replaced or cancelled since it was set.
            loop(S#st{t0q = T0Rest})
    end;
loop(#st{hibernate = true} = S) ->
    proc_lib:hibernate(?MODULE, wake, [S#st{hibernate = false}]);
loop(S) ->
    receive_event(S).

wake(S) ->
    receive_event(S).

receive_event(#st{parent = Parent, timers = Timers} = S) ->
    receive
        {system, From, Request} ->
            sys:handle_system_msg(Request, From, Parent, ?MODULE, [], S);
        {'EXIT', Parent, Reason} ->
            terminate(exit, Reason, undefined, S, {info, {'EXIT', Parent, Reason}});
        {'$gen_call', From, Request} ->
            handle_event(S, {{call, From}, Request});
        {'$gen_cast', Msg} ->
            handle_event(S, {cast, Msg});
        {timeout, Ref, {'$statem_timer', Type}} ->
            case Timers of
                #{Type := {Ref, Msg}} ->
                    handle_event(S#st{timers = maps:remove(Type, Timers)}, {Type, Msg});
                _ ->
                    %% A timer replaced or cancelled after it fired.
                    receive_event(S)
            end;
        Msg ->
            handle_event(S, {info, Msg})
    end.

%% Call the callback for Event, with the state machine's current state.
handle_event(S, Event) ->
    case run_callback(S, Event) of
        {result, Result} ->
            case parse_result(S, Result, true) of
                {continue, Kind, NextState, NewData, Actions} ->
                    transition(S, Event, Kind, NextState, NewData, Actions);
                {stop, Reason, NewData, Replies} ->
                    send_replies(Replies),
                    terminate(exit, Reason, undefined, S#st{data = NewData}, Event);
                {bad, Reason} ->
                    terminate(error, Reason, undefined, S, Event)
            end;
        {crash, Class, Reason, Stack} ->
            terminate(Class, Reason, Stack, S, Event)
    end.

%% A thrown value is the callback's return value, as in OTP.
run_callback(#st{module = Mod, mode = Mode, state = State, data = Data}, {Type, Content}) ->
    try
        case Mode of
            state_functions -> {result, Mod:State(Type, Content, Data)};
            handle_event_function -> {result, Mod:handle_event(Type, Content, State, Data)}
        end
    catch
        throw:Result -> {result, Result};
        Class:Reason:Stacktrace -> {crash, Class, Reason, Stacktrace}
    end.

%% Results of a state call or, with StateCall false, a state enter call, which
%% cannot change the state.
parse_result(S, Result, StateCall) ->
    #st{state = State, data = Data} = S,
    case Result of
        {next_state, NS, ND} -> next(State, NS, ND, [], StateCall, Result);
        {next_state, NS, ND, A} -> next(State, NS, ND, A, StateCall, Result);
        {keep_state, ND} -> {continue, keep, State, ND, []};
        {keep_state, ND, A} -> {continue, keep, State, ND, listify(A)};
        keep_state_and_data -> {continue, keep, State, Data, []};
        {keep_state_and_data, A} -> {continue, keep, State, Data, listify(A)};
        {repeat_state, ND} -> {continue, repeat, State, ND, []};
        {repeat_state, ND, A} -> {continue, repeat, State, ND, listify(A)};
        repeat_state_and_data -> {continue, repeat, State, Data, []};
        {repeat_state_and_data, A} -> {continue, repeat, State, Data, listify(A)};
        stop -> {stop, normal, Data, []};
        {stop, Reason} -> {stop, Reason, Data, []};
        {stop, Reason, ND} -> {stop, Reason, ND, []};
        {stop_and_reply, Reason, Replies} -> {stop, Reason, Data, listify(Replies)};
        {stop_and_reply, Reason, Replies, ND} -> {stop, Reason, ND, listify(Replies)};
        _ -> {bad, {bad_return_from_state_function, Result}}
    end.

next(State, NS, ND, A, _StateCall, _Result) when NS =:= State ->
    {continue, keep, NS, ND, listify(A)};
next(_State, NS, ND, A, true, _Result) ->
    {continue, next, NS, ND, listify(A)};
next(_State, _NS, _ND, _A, false, Result) ->
    {bad, {bad_state_enter_return_from_state_function, Result}}.

listify(L) when is_list(L) -> L;
listify(A) -> [A].

%% With state_enter, a change of state or a repeat first calls the callback
%% with the enter event; its actions join those of the state call.
transition(S, Event, Kind, NextState, NewData, Actions) ->
    case S#st.enter andalso Kind =/= keep of
        true ->
            Entered = S#st{state = NextState, data = NewData},
            CbEvent = {enter, S#st.state},
            case run_callback(Entered, CbEvent) of
                {result, Result} ->
                    case parse_result(Entered, Result, false) of
                        {continue, _, _, EnterData, EnterActions} ->
                            finish(S, Event, CbEvent, NextState, EnterData,
                                   Actions ++ EnterActions, true);
                        {stop, Reason, StopData, Replies} ->
                            send_replies(Replies),
                            terminate(exit, Reason, undefined, Entered#st{data = StopData}, CbEvent);
                        {bad, Reason} ->
                            terminate(error, Reason, undefined, Entered, CbEvent)
                    end;
                {crash, Class, Reason, Stack} ->
                    terminate(Class, Reason, Stack, Entered, CbEvent)
            end;
        false ->
            finish(S, Event, Event, NextState, NewData, Actions, true)
    end.

%% Do the transition: retry postponed events if the state changed, cancel
%% timers as OTP does, put inserted events first, start the new timeouts.
%% The event being handled is none for the initial transition.
finish(S, Event, CbEvent, NextState, NewData, Actions, _) ->
    case collect(Actions, false, false, [], []) of
        {error, Bad} ->
            terminate(error, Bad, undefined, S#st{state = NextState, data = NewData}, CbEvent);
        {Postpone, Hibernate, NextEvents, Timeouts} ->
            #st{state = OldState, postponed = Postponed0, q = Q, timers = Timers0} = S,
            Postponed1 = case Postpone andalso Event =/= none of
                true -> [Event | Postponed0];
                false -> Postponed0
            end,
            {Postponed2, Q1, Timers1} = case NextState =:= OldState of
                true ->
                    %% Only the event timeout is cancelled when the state stays.
                    {Postponed1, Q, cancel_timer(timeout, Timers0)};
                false ->
                    {[], lists:reverse(Postponed1) ++ Q,
                     cancel_timer(timeout, cancel_timer(state_timeout, Timers0))}
            end,
            S1 = S#st{state = NextState, data = NewData, postponed = Postponed2,
                      q = NextEvents ++ Q1, timers = Timers1, hibernate = Hibernate},
            loop(apply_timeouts(S1, lists:reverse(Timeouts), #{}))
    end.

%% The collected actions: {Postpone, Hibernate, NextEvents, Timeouts}, in
%% action order. Replies are sent as they are met.
collect([], Postpone, Hibernate, NextEventsR, TimeoutsR) ->
    {Postpone, Hibernate, lists:reverse(NextEventsR), lists:reverse(TimeoutsR)};
collect([Action | Rest], Postpone, Hibernate, NextEventsR, TimeoutsR) ->
    case Action of
        {reply, From, Reply} ->
            reply(From, Reply),
            collect(Rest, Postpone, Hibernate, NextEventsR, TimeoutsR);
        postpone ->
            collect(Rest, true, Hibernate, NextEventsR, TimeoutsR);
        {postpone, Bool} when is_boolean(Bool) ->
            collect(Rest, Bool, Hibernate, NextEventsR, TimeoutsR);
        hibernate ->
            collect(Rest, Postpone, true, NextEventsR, TimeoutsR);
        {hibernate, Bool} when is_boolean(Bool) ->
            collect(Rest, Postpone, Bool, NextEventsR, TimeoutsR);
        {next_event, Type, Content} ->
            case valid_event_type(Type) of
                true ->
                    collect(Rest, Postpone, Hibernate, [{Type, Content} | NextEventsR], TimeoutsR);
                false ->
                    {error, {bad_action_from_state_function, Action}}
            end;
        _ ->
            case timeout_action(Action) of
                {ok, Timeout} ->
                    collect(Rest, Postpone, Hibernate, NextEventsR, [Timeout | TimeoutsR]);
                error ->
                    {error, {bad_action_from_state_function, Action}}
            end
    end.

valid_event_type(internal) -> true;
valid_event_type(cast) -> true;
valid_event_type(info) -> true;
valid_event_type(timeout) -> true;
valid_event_type(state_timeout) -> true;
valid_event_type({call, _From}) -> true;
valid_event_type({timeout, _Name}) -> true;
valid_event_type(_) -> false.

%% {Type, Time, Msg, Opts}; a bare time is an event timeout of itself.
timeout_action(Time) when is_integer(Time), Time >= 0 -> {ok, {timeout, Time, Time, []}};
timeout_action(infinity) -> {ok, {timeout, infinity, infinity, []}};
timeout_action({timeout, cancel}) -> {ok, {timeout, infinity, cancel, []}};
timeout_action({state_timeout, cancel}) -> {ok, {state_timeout, infinity, cancel, []}};
timeout_action({{timeout, _Name} = Type, cancel}) -> {ok, {Type, infinity, cancel, []}};
timeout_action({timeout, Time, Msg}) -> timeout_time(timeout, Time, Msg, []);
timeout_action({timeout, Time, Msg, Opts}) -> timeout_time(timeout, Time, Msg, listify(Opts));
timeout_action({event_timeout, Time, Msg}) -> timeout_time(timeout, Time, Msg, []);
timeout_action({event_timeout, Time, Msg, Opts}) -> timeout_time(timeout, Time, Msg, listify(Opts));
timeout_action({state_timeout, Time, Msg}) -> timeout_time(state_timeout, Time, Msg, []);
timeout_action({state_timeout, Time, Msg, Opts}) -> timeout_time(state_timeout, Time, Msg, listify(Opts));
timeout_action({{timeout, _Name} = Type, Time, Msg}) -> timeout_time(Type, Time, Msg, []);
timeout_action({{timeout, _Name} = Type, Time, Msg, Opts}) -> timeout_time(Type, Time, Msg, listify(Opts));
timeout_action(_) -> error.

timeout_time(Type, Time, Msg, Opts) when Time =:= infinity; Time =:= update ->
    {ok, {Type, Time, Msg, Opts}};
timeout_time(Type, Time, Msg, Opts) when is_integer(Time) ->
    case valid_timeout_options(Opts) of
        true when Time >= 0; Opts =/= [] -> {ok, {Type, Time, Msg, Opts}};
        _ -> error
    end;
timeout_time(_, _, _, _) -> error.

valid_timeout_options([]) -> true;
valid_timeout_options([{abs, Bool} | Rest]) when is_boolean(Bool) -> valid_timeout_options(Rest);
valid_timeout_options(_) -> false.

%% The last action of each type wins; timeouts is the reversed action order.
apply_timeouts(S, [], _Seen) -> S;
apply_timeouts(S, [{Type, Time, Msg, Opts} | Rest], Seen) ->
    case Seen of
        #{Type := _} -> apply_timeouts(S, Rest, Seen);
        _ -> apply_timeouts(set_timeout(S, Type, Time, Msg, Opts), Rest, Seen#{Type => true})
    end.

set_timeout(#st{timers = Timers} = S, Type, Time, Msg, Opts) ->
    case Time of
        infinity ->
            S#st{timers = cancel_timer(Type, Timers)};
        update ->
            case Timers of
                #{Type := {Ref, _Old}} -> S#st{timers = Timers#{Type := {Ref, Msg}}};
                _ ->
                    %% Updating a timer that is not running delivers the
                    %% event at once, as OTP does.
                    Ref = make_ref(),
                    S#st{timers = Timers#{Type => {Ref, Msg}}, t0q = S#st.t0q ++ [{Type, Ref}]}
            end;
        0 when Opts =:= [] ->
            Timers1 = cancel_timer(Type, Timers),
            Ref = make_ref(),
            S#st{timers = Timers1#{Type => {Ref, Msg}}, t0q = S#st.t0q ++ [{Type, Ref}]};
        _ ->
            Timers1 = cancel_timer(Type, Timers),
            Delay = case proplists:get_value(abs, Opts, false) of
                true -> max(0, Time - erlang:monotonic_time(millisecond));
                false -> Time
            end,
            Ref = erlang:start_timer(Delay, self(), {'$statem_timer', Type}),
            S#st{timers = Timers1#{Type => {Ref, Msg}}}
    end.

%% A timer that already fired may have its message queued; receive_event
%% ignores it because the type no longer maps to that reference.
cancel_timer(Type, Timers) ->
    case Timers of
        #{Type := {Ref, _Msg}} ->
            erlang:cancel_timer(Ref, [{async, true}, {info, false}]),
            maps:remove(Type, Timers);
        _ -> Timers
    end.

%% --- ending ---

send_replies(Replies) ->
    lists:foreach(fun({reply, From, Reply}) -> reply(From, Reply);
                     (_) -> ok
                  end, Replies).

terminate(Class, Reason, Stacktrace, #st{module = Mod, state = State, data = Data} = S, Event) ->
    CallbackResult = try_terminate(Mod, Reason, State, Data),
    Stop = Class =:= exit andalso is_shutdown(Reason),
    case CallbackResult of
        {'EXIT', CClass, CReason, CStack} ->
            report(S, Event, CClass, CReason, CStack),
            erlang:raise(CClass, CReason, CStack);
        ok ->
            case Stop of
                true -> ok;
                false -> report(S, Event, Class, Reason, Stacktrace)
            end,
            case Class of
                exit -> exit(Reason);
                _ -> erlang:raise(Class, Reason, Stacktrace)
            end
    end.

try_terminate(Mod, Reason, State, Data) ->
    case lists:member({terminate, 3}, Mod:module_info(exports)) of
        true ->
            try Mod:terminate(Reason, State, Data), ok
            catch
                throw:_ -> ok;
                Class:Failure:Stack -> {'EXIT', Class, Failure, Stack}
            end;
        false -> ok
    end.

is_shutdown(normal) -> true;
is_shutdown(shutdown) -> true;
is_shutdown({shutdown, _}) -> true;
is_shutdown(_) -> false.

report(#st{name = Name, state = State, data = Data}, Event, Class, Reason, Stacktrace) ->
    Fields = case Stacktrace of
        undefined -> [Name, Event, {State, Data}, Class, Reason];
        _ -> [Name, Event, {State, Data}, Class, {Reason, Stacktrace}]
    end,
    error_logger:error_msg(
      "** State machine ~p terminating~n** Last event = ~p~n"
      "** When server state = ~p~n** Reason for termination = ~p:~p~n",
      Fields).

%% --- sys callbacks ---

system_continue(_Parent, _Debug, S) -> loop(S).

system_terminate(Reason, _Parent, _Debug, S) ->
    terminate(exit, Reason, undefined, S, {info, sys_terminate}).

system_get_state(#st{state = State, data = Data}) -> {ok, {State, Data}}.

system_replace_state(StateFun, #st{state = State, data = Data} = S) ->
    {NState, NData} = StateFun({State, Data}),
    {ok, {NState, NData}, S#st{state = NState, data = NData}}.

format_status(_Opt, [_PDict, SysState, Parent, Debug, #st{name = Name, state = State, data = Data}]) ->
    [{header, "Status for state machine " ++ lists:flatten(io_lib:format("~p", [Name]))},
     {data, [{"Status", SysState}, {"Parent", Parent}, {"Logged events", Debug}]},
     {data, [{"State", {State, Data}}]}].

%% --- client side ---

call(ServerRef, Request) ->
    call(ServerRef, Request, infinity, [ServerRef, Request]).

call(ServerRef, Request, Timeout) ->
    call(ServerRef, Request, Timeout, [ServerRef, Request, Timeout]).

call(ServerRef, Request, Timeout, Args) ->
    Pid = case resolve(ServerRef) of
        undefined -> exit({noproc, {?MODULE, call, Args}});
        Resolved -> Resolved
    end,
    T = case Timeout of
        {clean_timeout, CT} -> CT;
        {dirty_timeout, DT} -> DT;
        _ -> Timeout
    end,
    Ref = erlang:monitor(process, Pid, [{alias, demonitor}]),
    Tag = [alias | Ref],
    Pid ! {'$gen_call', {self(), Tag}, Request},
    receive
        {Tag, Reply} ->
            erlang:demonitor(Ref, [flush]),
            Reply;
        {'DOWN', Ref, process, _Pid, Reason} ->
            exit({Reason, {?MODULE, call, Args}})
    after T ->
        erlang:demonitor(Ref, [flush]),
        nera_internal:expose_call_replies(),
        receive
            {Tag, Reply} -> Reply
        after 0 ->
            exit({timeout, {?MODULE, call, Args}})
        end
    end.

cast(ServerRef, Msg) ->
    case resolve(ServerRef) of
        undefined -> ok;
        Pid -> Pid ! {'$gen_cast', Msg}, ok
    end.

reply(Replies) when is_list(Replies) ->
    send_replies(Replies);
reply({reply, From, Reply}) ->
    reply(From, Reply).

reply({Pid, [alias | Ref] = Tag}, Reply) when is_pid(Pid), is_reference(Ref) ->
    Ref ! {Tag, Reply},
    ok;
reply({Pid, Tag}, Reply) when is_pid(Pid) ->
    Pid ! {Tag, Reply},
    ok.

stop(ServerRef) ->
    stop(ServerRef, normal, infinity).

stop(ServerRef, Reason, Timeout) ->
    case resolve(ServerRef) of
        undefined -> exit(noproc);
        Pid -> proc_lib:stop(Pid, Reason, Timeout)
    end.

resolve(Pid) when is_pid(Pid) -> Pid;
resolve(Name) when is_atom(Name) -> whereis(Name);
resolve({local, Name}) when is_atom(Name) -> whereis(Name).

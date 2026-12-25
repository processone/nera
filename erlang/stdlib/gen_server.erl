%% Minimal gen_server implementation for nera.
%%
%% Supports the subset of OTP gen_server needed by typical applications:
%% - start/3, start/4, start_link/3, start_link/4
%% - call/2, call/3
%% - cast/2
%% - reply/2
%% - handle_call, handle_cast callbacks
%% - handle_info and terminate callbacks, optional as in OTP; without
%%   handle_info a message is logged as a warning and dropped
%% - a value a callback throws is read as its return value, as in OTP
%% - callback actions: idle and message timeouts, hibernation, and continuations
%% - a callback that raises, exits or returns a malformed value stops the
%%   server through terminate/2; a well-formed timer outside the clock range
%%   fails with badarg before acknowledgement or reply, as in OTP
%% - a server that traps exits stops when its parent exits, as in OTP
%% - abnormal termination logs the server, last message, state and reason,
%%   plus client information for a call, when available
%% - format_status/1 and format_status/2 can redact termination reports
%%
%% - the sys protocol: get_state, replace_state, get_status, suspend, resume
%%   and terminate, also behind stop/1,3
%% - send_request/2,4 with receive_response, wait_response and check_response
%%   and the request id collections (reqids_*)
%% - enter_loop/3,4,5 for a process started with proc_lib
%%
%% Not supported: code_change, hibernate_after start option, {global, _} and
%% {via, _, _} names, multi_call.

-module(gen_server).
-export([start/3, start/4,
         start_link/3, start_link/4,
         call/2, call/3,
         cast/2, abcast/2, abcast/3,
         reply/2,
         stop/1, stop/3,
         enter_loop/3, enter_loop/4, enter_loop/5,
         send_request/2, send_request/4,
         receive_response/2, receive_response/3,
         wait_response/2, wait_response/3,
         check_response/2, check_response/3,
         reqids_new/0, reqids_size/1, reqids_add/3, reqids_to_list/1]).

%% sys callbacks
-export([system_continue/3, system_terminate/4,
         system_get_state/1, system_replace_state/2,
         format_status/2]).

-export([wake/3]).

-record(server, {parent, module, name, timer_tag}).

%% Nera's monotonic clock starts at zero and uses signed 64-bit nanoseconds.
-define(MAX_MONOTONIC_MILLISECONDS, (((1 bsl 63) - 1) div 1000000)).

%% start(Mod, Args, Opts) -> {ok, Pid} | ignore | {error, Reason}
start(Mod, Args, _Opts) ->
    start_internal(Mod, Args, false, none).

%% start({local, Name}, Mod, Args, Opts)
start({local, Name}, Mod, Args, _Opts) ->
    start_internal(Mod, Args, false, Name);
start(Mod, Args, Opts, _Extra) ->
    start(Mod, Args, Opts).

%% start_link(Mod, Args, Opts) -> {ok, Pid} | ignore | {error, Reason}
start_link(Mod, Args, _Opts) ->
    start_internal(Mod, Args, true, none).

%% start_link({local, Name}, Mod, Args, Opts)
start_link({local, Name}, Mod, Args, _Opts) ->
    start_internal(Mod, Args, true, Name).

%% A name that is already registered gives {error, {already_started, Pid}}.
%% Otherwise the caller monitors the new server from the moment it is spawned,
%% so it gets an answer even when init/1 crashes and no acknowledgement comes,
%% as OTP's proc_lib does: {error, Reason} for a caller that traps exits or did
%% not link. A linked caller that does not trap exits exits with Reason.
%% When init/1 returns {error, Reason} or ignore, the server answers with that
%% value and exits normally, so every caller gets it. As in OTP, the caller of
%% start_link is the server's parent, and a server started without a link is
%% its own parent.
start_internal(Mod, Args, Link, MaybeName) ->
    case whereis_name(MaybeName) of
        undefined -> spawn_server(Mod, Args, Link, MaybeName);
        Pid -> {error, {already_started, Pid}}
    end.

spawn_server(Mod, Args, Link, MaybeName) ->
    Parent = self(),
    Ref = make_ref(),
    SpawnOpts = case Link of
        true -> [link, monitor];
        false -> [monitor]
    end,
    {Pid, MRef} = spawn_opt(fun() -> init_it(Mod, Args, Parent, Link, Ref, MaybeName) end,
                            SpawnOpts),
    receive
        {ack, Ref, ok} ->
            erlang:demonitor(MRef, [flush]),
            {ok, Pid};
        {nack, Ref, Return} ->
            %% The server exits normally right after this answer.
            receive {'DOWN', MRef, process, Pid, _} -> ok end,
            flush_exit(Pid),
            Return;
        {'DOWN', MRef, process, Pid, Reason} ->
            flush_exit(Pid),
            {error, Reason}
    end.

init_it(Mod, Args, Parent, Link, Ref, MaybeName) ->
    case register_name(MaybeName) of
        true ->
            init_server(Mod, Args, Parent, Link, Ref, MaybeName);
        {false, Pid} ->
            Parent ! {nack, Ref, {error, {already_started, Pid}}}
    end.

init_server(Mod, Args, Starter, Link, Ref, MaybeName) ->
    Parent = case Link of true -> Starter; false -> self() end,
    Name = case MaybeName of none -> self(); _ -> MaybeName end,
    Server = #server{parent = Parent, module = Mod, name = Name, timer_tag = make_ref()},
    case init_mod(Mod, Args) of
        {ok, {ok, State}} ->
            ack_and_loop(Starter, Ref, Server, State, infinity);
        {ok, {ok, State, Action} = Return} ->
            case handle_action(Server, Action) of
                error -> init_failed(Mod, MaybeName, {bad_return_value, Return}, true);
                LoopAction -> ack_and_loop(Starter, Ref, Server, State, LoopAction)
            end;
        {ok, {stop, Reason}} ->
            init_failed(Mod, MaybeName, Reason, not is_shutdown(Reason));
        {ok, {error, _} = Error} ->
            %% OTP 26 and later: a silent failure, without an error report.
            unregister_name(MaybeName),
            Starter ! {nack, Ref, Error};
        {ok, ignore} ->
            unregister_name(MaybeName),
            Starter ! {nack, Ref, ignore};
        {ok, Else} ->
            init_failed(Mod, MaybeName, {bad_return_value, Else}, true);
        {'EXIT', error, Reason, Stacktrace} ->
            init_failed(Mod, MaybeName, {Reason, Stacktrace}, true);
        {'EXIT', exit, Reason, _Stacktrace} ->
            init_failed(Mod, MaybeName, Reason, not is_shutdown(Reason))
    end.

%% A thrown value is init/1's return value, as in OTP.
init_mod(Mod, Args) ->
    try
        {ok, Mod:init(Args)}
    catch
        throw:Return -> {ok, Return};
        Class:Reason:Stacktrace -> {'EXIT', Class, Reason, Stacktrace}
    end.

%% Free the name before exiting, so the caller can start the server again as
%% soon as it gets {error, Reason}. Report says whether OTP logs the failure.
init_failed(Mod, MaybeName, Reason, Report) ->
    case Report of
        true -> error_logger:error_msg("~p:init/1 failed: ~p~n", [Mod, Reason]);
        false -> ok
    end,
    unregister_name(MaybeName),
    exit(Reason).

%% Reasons OTP does not report as a crash.
is_shutdown(normal) -> true;
is_shutdown(shutdown) -> true;
is_shutdown({shutdown, _}) -> true;
is_shutdown(_) -> false.

whereis_name(none) -> undefined;
whereis_name(Name) -> whereis(Name).

%% Another process may take the name between the caller's check and here.
register_name(none) -> true;
register_name(Name) ->
    try register(Name, self())
    catch error:badarg -> {false, whereis(Name)}
    end.

unregister_name(none) -> ok;
unregister_name(Name) ->
    try unregister(Name) catch error:badarg -> ok end,
    ok.

ack_and_loop(Starter, Ref, Server, State, LoopAction) ->
    Starter ! {ack, Ref, ok},
    loop(Server, State, LoopAction).

%% A caller that traps exits gets {'EXIT', Pid, Reason} through the link before
%% the 'DOWN' message; consume it, as OTP's proc_lib does.
flush_exit(Pid) ->
    unlink(Pid),
    receive {'EXIT', Pid, _} -> ok after 0 -> ok end.

loop(#server{module = Mod} = Server, State, {continue, Continue} = Action) ->
    handle_common_reply(try_dispatch(Mod, handle_continue, Continue, State),
                        Server, State, Action, undefined);
loop(Server, State, {immediate, Wait, Msg}) ->
    collect_if_hibernating(Wait),
    receive_message(Server, State, infinity, none, Msg);
loop(Server, State, {timer, Wait, Timer}) ->
    wait_for_message(Server, State, Wait, Timer);
loop(Server, State, Wait) ->
    wait_for_message(Server, State, Wait, none).

collect_if_hibernating(hibernate) -> erlang:garbage_collect();
collect_if_hibernating(infinity) -> ok.

wait_for_message(Server, State, hibernate, Timer) ->
    receive
        Msg ->
            erlang:garbage_collect(),
            receive_message(Server, State, hibernate, Timer, Msg)
    after 0 ->
        erlang:hibernate(?MODULE, wake, [Server, State, Timer])
    end;
wait_for_message(Server, State, Wait, Timer) ->
    receive
        Msg -> receive_message(Server, State, Wait, Timer, Msg)
    after Wait ->
        dispatch_message(Server, State, timeout)
    end.

%% erlang:hibernate/3 resumes at an exported MFA without the old stack.
wake(Server, State, Timer) ->
    receive
        Msg -> receive_message(Server, State, hibernate, Timer, Msg)
    end.

receive_message(#server{parent = Parent} = Server, State, _Wait, Timer,
                {'EXIT', Parent, Reason} = Exit) ->
    %% A trapping server stops with its parent's reason; otherwise the link stops it.
    cancel_timeout(Timer),
    stop(Server, State, Exit, undefined, Reason);
receive_message(#server{parent = Parent} = Server, State, Wait, Timer,
                {system, From, Request}) ->
    sys:handle_system_msg(Request, From, Parent, ?MODULE, [],
                          {Server, State, Wait, Timer});
receive_message(#server{timer_tag = Tag} = Server, State, Wait, Timer, {timeout, Ref, Tag}) ->
    case Timer of
        {Ref, Msg} -> dispatch_message(Server, State, Msg);
        %% A cancelled timer may already be in the mailbox. Only this server's
        %% private tag identifies it; other timeout tuples are ordinary messages.
        _ -> wait_for_message(Server, State, Wait, Timer)
    end;
receive_message(Server, State, _Wait, Timer, Msg) ->
    cancel_timeout(Timer),
    dispatch_message(Server, State, Msg).

cancel_timeout(none) -> ok;
cancel_timeout({Ref, _Msg}) -> erlang:cancel_timer(Ref, [{async, true}, {info, false}]).

dispatch_message(#server{module = Mod} = Server, State, {'$gen_call', From, Request}) ->
    case try_handle_call(Mod, Request, From, State) of
        {ok, {reply, Reply, NewState}} ->
            reply(From, Reply),
            loop(Server, NewState, infinity);
        {ok, {reply, Reply, NewState, Action} = Return} ->
            case handle_action(Server, Action) of
                error -> stop(Server, State, Request, From, {bad_return_value, Return});
                LoopAction ->
                    reply(From, Reply),
                    loop(Server, NewState, LoopAction)
            end;
        {ok, {stop, Reason, Reply, NewState}} ->
            %% OTP replies after cleanup, even when terminate/2 raises.
            try stop(Server, NewState, Request, From, Reason)
            after reply(From, Reply)
            end;
        Result ->
            handle_common_reply(Result, Server, State, Request, From)
    end;
dispatch_message(#server{module = Mod} = Server, State, {'$gen_cast', Msg} = Cast) ->
    handle_common_reply(try_dispatch(Mod, handle_cast, Msg, State),
                        Server, State, Cast, undefined);
dispatch_message(#server{module = Mod} = Server, State, Info) ->
    handle_common_reply(try_dispatch(Mod, handle_info, Info, State),
                        Server, State, Info, undefined).

handle_action(_Server, infinity) -> infinity;
handle_action(_Server, Time) when is_integer(Time), Time >= 0 -> Time;
handle_action(_Server, hibernate) -> hibernate;
handle_action(_Server, {continue, _} = Action) -> Action;
handle_action(Server, {Kind, Time, Msg}) when Kind =:= timeout; Kind =:= hibernate ->
    timeout_action(Server, Kind, Time, Msg, false);
handle_action(Server, {Kind, Time, Msg, Options}) when Kind =:= timeout; Kind =:= hibernate ->
    Opts = case is_list(Options) of true -> Options; false -> [Options] end,
    timeout_options(Server, Kind, Time, Msg, Opts, false);
handle_action(_Server, _Action) -> error.

timeout_options(Server, Kind, Time, Msg, [{abs, Abs} | Opts], _Previous)
  when is_boolean(Abs) ->
    timeout_options(Server, Kind, Time, Msg, Opts, Abs);
timeout_options(Server, Kind, Time, Msg, [], Abs) ->
    timeout_action(Server, Kind, Time, Msg, Abs);
timeout_options(_Server, _Kind, _Time, _Msg, _Opts, _Abs) -> error.

timeout_action(_Server, Kind, infinity, _Msg, _Abs) -> idle_action(Kind);
timeout_action(_Server, Kind, 0, Msg, false) -> {immediate, idle_action(Kind), Msg};
timeout_action(#server{timer_tag = Tag}, Kind, Time, Msg, Abs)
  when is_integer(Time), (Abs orelse Time >= 0) ->
    Now = erlang:monotonic_time(millisecond),
    Deadline = case Abs of true -> Time; false -> Now + Time end,
    %% Validate before clamping a past deadline or arming the relative timer.
    case Deadline >= 0 andalso Deadline =< ?MAX_MONOTONIC_MILLISECONDS of
        true ->
            Delay = max(0, Deadline - Now),
            {timer, idle_action(Kind), {erlang:start_timer(Delay, self(), Tag), Msg}};
        false ->
            %% The action has a valid shape, but its timer cannot be scheduled.
            error(badarg)
    end;
timeout_action(_Server, _Kind, _Time, _Msg, _Abs) -> error.

idle_action(timeout) -> infinity;
idle_action(hibernate) -> hibernate.

%% As in OTP, a callback that raises or returns a value gen_server does not
%% accept stops the server through terminate/2, which gets the state from
%% before that callback ran.
handle_common_reply(Result, Server, State, Msg, From) ->
    case Result of
        {ok, {noreply, NewState}} ->
            loop(Server, NewState, infinity);
        {ok, {noreply, NewState, Action} = Return} ->
            case handle_action(Server, Action) of
                error -> stop(Server, State, Msg, From, {bad_return_value, Return});
                LoopAction -> loop(Server, NewState, LoopAction)
            end;
        {ok, {stop, Reason, NewState}} ->
            stop(Server, NewState, Msg, From, Reason);
        {'EXIT', Class, Reason, Stacktrace} ->
            terminate(Server, State, Msg, From, Class, Reason, Stacktrace);
        {ok, BadReturn} ->
            stop(Server, State, Msg, From, {bad_return_value, BadReturn})
    end.

%% The try stays outside the receive loop so the loop remains tail-recursive.
%% A thrown value is the callback's return value, as in OTP.
try_handle_call(Mod, Request, From, State) ->
    try
        {ok, Mod:handle_call(Request, From, State)}
    catch
        throw:Return -> {ok, Return};
        Class:Reason:Stacktrace -> {'EXIT', Class, Reason, Stacktrace}
    end.

try_dispatch(Mod, Callback, Msg, State) ->
    try
        {ok, Mod:Callback(Msg, State)}
    catch
        throw:Return -> {ok, Return};
        error:undef:Stacktrace when Callback =:= handle_info ->
            no_handle_info(Mod, Msg, State, Stacktrace);
        Class:Reason:Stacktrace -> {'EXIT', Class, Reason, Stacktrace}
    end.

%% handle_info/2 is optional, as in OTP: a module without it logs the message
%% as a warning and keeps its state. The export is checked only after undef,
%% as OTP does, so an undef raised inside an exported handle_info/2 still
%% stops the server.
no_handle_info(Mod, Msg, State, Stacktrace) ->
    case is_exported(Mod, handle_info, 2) of
        false ->
            error_logger:warning_msg(
              "** Undefined handle_info in ~p~n** Unhandled message: ~tp~n",
              [Mod, Msg]),
            {ok, {noreply, State}};
        true ->
            {'EXIT', error, undef, Stacktrace}
    end.

stop(Server, State, Msg, From, Reason) ->
    terminate(Server, State, Msg, From, exit, Reason, undefined).

terminate(#server{module = Mod} = Server, State, Msg, From, Class, Reason, Stacktrace) ->
    case terminate_callback(Mod, terminate_reason(Class, Reason, Stacktrace), State) of
        {'EXIT', CleanupClass, CleanupReason, CleanupStacktrace} ->
            %% OTP reports a failing terminate/2 even if the original stop was normal.
            report_termination(Server, State, Msg, From, CleanupReason, CleanupStacktrace),
            erlang:raise(CleanupClass, CleanupReason, CleanupStacktrace);
        ok ->
            case Class =:= exit andalso is_shutdown(Reason) of
                true -> ok;
                false -> report_termination(Server, State, Msg, From, Reason, Stacktrace)
            end,
            case Stacktrace of
                undefined -> exit(Reason);
                _ -> erlang:raise(Class, Reason, Stacktrace)
            end
    end.

terminate_reason(error, Reason, Stacktrace) -> {Reason, Stacktrace};
terminate_reason(exit, Reason, _Stacktrace) -> Reason.

report_reason(Reason, undefined) -> Reason;
report_reason(Reason, Stacktrace) -> {Reason, Stacktrace}.

%% terminate/2 is optional; a returned or thrown value cannot override the exit.
terminate_callback(Mod, Reason, State) ->
    case is_exported(Mod, terminate, 2) of
        true ->
            try
                Mod:terminate(Reason, State),
                ok
            catch
                throw:_ -> ok;
                Class:Failure:Stacktrace -> {'EXIT', Class, Failure, Stacktrace}
            end;
        false -> ok
    end.

report_termination(#server{module = Mod, name = Name}, State, Msg, From, Reason, Stacktrace) ->
    {ReportState, ReportMsg, ReportReason} = termination_status(Mod, State, Msg, Reason, Stacktrace),
    {ClientFormat, ClientArgs} = client_report(From),
    Fields = [Name, ReportMsg, ReportState, ReportReason | ClientArgs],
    error_logger:error_msg(
      "** Generic server ~ts terminating~n** Last message in was ~ts~n"
      "** When Server state == ~ts~n** Reason for termination ==~n** ~ts~n" ++ ClientFormat,
      [nera_internal:format_crash_term(Field) || Field <- Fields]).

termination_status(Mod, State, Msg, Reason, Stacktrace) ->
    case is_exported(Mod, format_status, 1) of
        true ->
            Status = #{state => State, message => Msg, reason => Reason, log => []},
            try Mod:format_status(Status) of
                #{state := NewState, message := NewMsg, reason := NewReason, log := _} ->
                    {NewState, NewMsg, report_reason(NewReason, Stacktrace)};
                _ -> format_status_failed()
            catch
                _:_ -> format_status_failed()
            end;
        false ->
            {format_legacy_state(Mod, State), Msg, report_reason(Reason, Stacktrace)}
    end.

%% A broken redaction hook must not put the unredacted fields in the log.
format_status_failed() ->
    {redacted, redacted, format_status_failed}.

format_legacy_state(Mod, State) ->
    case is_exported(Mod, format_status, 2) of
        true ->
            try Mod:format_status(terminate, [get(), State])
            catch
                throw:Result -> Result;
                _:_ -> format_status_failed
            end;
        false -> State
    end.

client_report({Pid, _Tag}) when is_pid(Pid) ->
    case nera_internal:try_process_info(Pid, [current_stacktrace, registered_name]) of
        [{current_stacktrace, Stacktrace}, {registered_name, Name}] ->
            Client = case Name of [] -> Pid; _ -> Name end,
            case Stacktrace of
                [] -> {"** Client ~ts stacktrace unavailable~n", [Client]};
                _ -> {"** Client ~ts stacktrace~n** ~ts~n", [Client, Stacktrace]}
            end;
        undefined ->
            {"** Client ~ts is dead~n", [Pid]};
        unavailable ->
            {"** Client ~ts stacktrace unavailable~n", [Pid]}
    end;
client_report(_) -> {[], []}.

is_exported(Mod, Function, Arity) ->
    lists:member({Function, Arity}, Mod:module_info(exports)).

%% sys callbacks. Misc carries the loop's state, so a suspended server
%% resumes with its pending timeout.
system_continue(_Parent, _Debug, {Server, State, Wait, Timer}) ->
    wait_for_message(Server, State, Wait, Timer).

system_terminate(Reason, _Parent, _Debug, {Server, State, _Wait, Timer}) ->
    cancel_timeout(Timer),
    stop(Server, State, [], undefined, Reason).

system_get_state({_Server, State, _Wait, _Timer}) ->
    {ok, State}.

system_replace_state(StateFun, {Server, State, Wait, Timer}) ->
    NState = StateFun(State),
    {ok, NState, {Server, NState, Wait, Timer}}.

format_status(_Opt, [_PDict, SysState, Parent, Debug, {#server{module = Mod, name = Name}, State, _, _}]) ->
    [{header, "Status for generic server " ++ lists:flatten(io_lib:format("~p", [Name]))},
     {data, [{"Status", SysState}, {"Parent", Parent}, {"Logged events", Debug}]},
     {data, [{"State", format_state(Mod, State)}]}].

format_state(Mod, State) ->
    case is_exported(Mod, format_status, 2) of
        true ->
            try Mod:format_status(normal, [get(), State])
            catch _:_ -> State
            end;
        false -> State
    end.

%% stop/1,3 end the server through the system protocol, so terminate/2 runs.
stop(ServerRef) ->
    stop(ServerRef, normal, infinity).

stop(ServerRef, Reason, Timeout) ->
    case resolve_name(ServerRef) of
        undefined -> exit(noproc);
        Pid -> proc_lib:stop(Pid, Reason, Timeout)
    end.

%% enter_loop/3,4,5 turn the calling process, started with proc_lib, into a
%% server. Its parent is the first ancestor.
enter_loop(Mod, Options, State) ->
    enter_loop(Mod, Options, State, self(), infinity).

enter_loop(Mod, Options, State, ServerName = {local, _}) ->
    enter_loop(Mod, Options, State, ServerName, infinity);
enter_loop(Mod, Options, State, Timeout) ->
    enter_loop(Mod, Options, State, self(), Timeout).

enter_loop(Mod, _Options, State, ServerName, Timeout) ->
    Name = case ServerName of
        {local, N} -> register(N, self()), N;
        _ -> self()
    end,
    Parent = case get('$ancestors') of
        [PPid | _] when is_pid(PPid) -> PPid;
        [PName | _] when is_atom(PName) -> whereis(PName);
        _ -> exit(process_was_not_started_by_proc_lib)
    end,
    Server = #server{parent = Parent, module = Mod, name = Name, timer_tag = make_ref()},
    loop(Server, State, Timeout).

%% abcast reaches only registered names on this node; there is no distribution.
abcast(Name, Request) ->
    abcast([node()], Name, Request).

abcast(Nodes, Name, Request) when is_list(Nodes), is_atom(Name) ->
    Local = node(),
    lists:foreach(fun(Node) when Node =:= Local ->
                          case whereis(Name) of
                              undefined -> ok;
                              Pid -> Pid ! {'$gen_cast', Request}, ok
                          end;
                     (_Node) -> ok
                  end, Nodes),
    abcast.

%% send_request/2 returns a request id: the monitor reference, which is also
%% the reply alias, so no other message can be taken for the answer.
send_request(ServerRef, Request) ->
    case resolve_name(ServerRef) of
        undefined ->
            %% A monitor on a name nobody holds yields an immediate noproc.
            Ref = erlang:monitor(process, dead_server_name()),
            {request, Ref, ServerRef};
        Pid ->
            Ref = erlang:monitor(process, Pid, [{alias, demonitor}]),
            Pid ! {'$gen_call', {self(), [alias | Ref]}, Request},
            {request, Ref, ServerRef}
    end.

dead_server_name() ->
    '$nera_gen_server_noproc'.

send_request(ServerRef, Request, Label, ReqIds) ->
    ReqId = send_request(ServerRef, Request),
    reqids_add(ReqId, Label, ReqIds).

reqids_new() -> #{}.

reqids_size(ReqIds) -> map_size(ReqIds).

reqids_add({request, Ref, _} = ReqId, Label, ReqIds) when is_reference(Ref) ->
    case is_map_key(Ref, ReqIds) of
        true -> error(badarg);
        false -> ReqIds#{Ref => {ReqId, Label}}
    end;
reqids_add(_, _, _) -> error(badarg).

reqids_to_list(ReqIds) ->
    [{ReqId, Label} || {_Ref, {ReqId, Label}} <- maps:to_list(ReqIds)].

%% Wait for the answer, abandoning the request on timeout.
receive_response({request, Ref, ServerRef}, Timeout) ->
    receive
        {[alias | Ref], Reply} ->
            erlang:demonitor(Ref, [flush]),
            {reply, Reply};
        {'DOWN', Ref, process, _Object, Reason} ->
            {error, {Reason, ServerRef}}
    after Timeout ->
        erlang:demonitor(Ref, [flush]),
        timeout
    end.

%% Like receive_response/2, but a timeout leaves the request waiting.
wait_response({request, Ref, ServerRef}, Timeout) ->
    receive
        {[alias | Ref], Reply} ->
            erlang:demonitor(Ref, [flush]),
            {reply, Reply};
        {'DOWN', Ref, process, _Object, Reason} ->
            {error, {Reason, ServerRef}}
    after Timeout ->
        timeout
    end.

%% The collection forms return {Response, Label, NewReqIds}, no_request when
%% the collection is empty, or timeout.
receive_response(ReqIds, Timeout, Delete) ->
    collection_response(ReqIds, Timeout, Delete, true).

wait_response(ReqIds, Timeout, Delete) ->
    collection_response(ReqIds, Timeout, Delete, false).

collection_response(ReqIds, _Timeout, _Delete, _Abandon) when map_size(ReqIds) =:= 0 ->
    no_request;
collection_response(ReqIds, Timeout, Delete, Abandon) ->
    receive
        {[alias | Ref], Reply} when is_reference(Ref), is_map_key(Ref, ReqIds) ->
            erlang:demonitor(Ref, [flush]),
            collection_result({reply, Reply}, Ref, ReqIds, Delete);
        {'DOWN', Ref, process, _Object, Reason} when is_map_key(Ref, ReqIds) ->
            {{request, _, ServerRef}, _} = maps:get(Ref, ReqIds),
            collection_result({error, {Reason, ServerRef}}, Ref, ReqIds, Delete)
    after Timeout ->
        case Abandon of
            true -> maps:foreach(fun(Ref, _) -> erlang:demonitor(Ref, [flush]) end, ReqIds);
            false -> ok
        end,
        timeout
    end.

collection_result(Response, Ref, ReqIds, Delete) ->
    {_ReqId, Label} = maps:get(Ref, ReqIds),
    Rest = case Delete of
        true -> maps:remove(Ref, ReqIds);
        false -> ReqIds
    end,
    {Response, Label, Rest}.

%% check_response matches an arbitrary message against the request, so a
%% process that already took the message from its mailbox can finish it.
check_response({'DOWN', Ref, process, _Object, Reason}, {request, Ref, ServerRef}) ->
    {error, {Reason, ServerRef}};
check_response({[alias | Ref], Reply}, {request, Ref, _ServerRef}) ->
    erlang:demonitor(Ref, [flush]),
    {reply, Reply};
check_response(_Msg, {request, _Ref, _ServerRef}) ->
    no_reply.

check_response(Msg, ReqIds, Delete) ->
    case Msg of
        {[alias | Ref], Reply} when is_reference(Ref) ->
            case maps:is_key(Ref, ReqIds) of
                true ->
                    erlang:demonitor(Ref, [flush]),
                    collection_result({reply, Reply}, Ref, ReqIds, Delete);
                false -> no_reply
            end;
        {'DOWN', Ref, process, _Object, Reason} when is_reference(Ref) ->
            case maps:is_key(Ref, ReqIds) of
                true ->
                    {{request, _, ServerRef}, _} = maps:get(Ref, ReqIds),
                    collection_result({error, {Reason, ServerRef}}, Ref, ReqIds, Delete);
                false -> no_reply
            end;
        _ ->
            case map_size(ReqIds) of
                0 -> no_request;
                _ -> no_reply
            end
    end.

%% call/2 — synchronous call with default timeout (5000ms).
call(ServerRef, Request) ->
    call(ServerRef, Request, 5000, [ServerRef, Request]).

%% call/3 — synchronous call with timeout.
call(ServerRef, Request, Timeout) ->
    call(ServerRef, Request, Timeout, [ServerRef, Request, Timeout]).

call(ServerRef, Request, Timeout, Args) ->
    Pid = case resolve_name(ServerRef) of
        undefined when is_atom(ServerRef) ->
            exit({noproc, {?MODULE, call, Args}});
        Resolved -> Resolved
    end,
    case Timeout of
        T when Pid =:= self(), is_integer(T), T >= 0, T =< 16#ffffffff ->
            exit({calling_self, {?MODULE, call, Args}});
        T when is_integer(T), T >= 0, T =< 16#ffffffff ->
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
            end;
        _ ->
            %% The old receive lets an already queued DOWN win over timeout_value.
            Ref = monitor(process, Pid),
            %% The callback can build a five-tuple on its tag. Keep the tag
            %% distinct from the reference demonitor/2 uses for flushing.
            Tag = make_ref(),
            Pid ! {'$gen_call', {self(), Tag}, Request},
            receive
                {Tag, Reply} ->
                    erlang:demonitor(Ref, [flush]),
                    Reply;
                {'DOWN', Ref, process, _Pid, Reason} ->
                    exit({Reason, {?MODULE, call, Args}})
            after Timeout ->
                erlang:demonitor(Ref, [flush]),
                exit({timeout, {?MODULE, call, Args}})
            end
    end.

%% cast/2 — asynchronous message.
cast(ServerRef, Msg) ->
    case resolve_name(ServerRef) of
        undefined -> ok;
        Pid ->
            Pid ! {'$gen_cast', Msg},
            ok
    end.

%% reply/2 — send a reply to a caller (used in handle_call or deferred).
reply({_Pid, [alias | Ref] = Tag}, Reply) when is_reference(Ref) ->
    Ref ! {Tag, Reply},
    ok;
reply({Pid, Ref}, Reply) ->
    Pid ! {Ref, Reply},
    ok.

%% Resolve a name reference to a PID.
resolve_name(Pid) when is_pid(Pid) -> Pid;
resolve_name(Name) when is_atom(Name) -> whereis(Name);
resolve_name({local, Name}) -> whereis(Name);
resolve_name({global, _Name}) -> error(global_not_supported).

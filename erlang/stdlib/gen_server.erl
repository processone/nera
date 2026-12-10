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
%% - a callback that raises, exits or returns an unknown value stops the
%%   server through terminate/2, with OTP's reason; timeouts and other
%%   actions in a return are ignored
%% - a server that traps exits stops when its parent exits, as in OTP
%%
%% Not supported: sys protocol, code_change, format_status, hibernate.

-module(gen_server).
-export([start/3, start/4,
         start_link/3, start_link/4,
         call/2, call/3,
         cast/2,
         reply/2]).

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

init_server(Mod, Args, Parent, Link, Ref, MaybeName) ->
    case init_mod(Mod, Args) of
        {ok, {ok, State}} ->
            Parent ! {ack, Ref, ok},
            loop(loop_parent(Parent, Link), Mod, State);
        {ok, {ok, State, _Timeout}} ->
            Parent ! {ack, Ref, ok},
            loop(loop_parent(Parent, Link), Mod, State);
        {ok, {stop, Reason}} ->
            init_failed(Mod, MaybeName, Reason, not is_shutdown(Reason));
        {ok, {error, _} = Error} ->
            %% OTP 26 and later: a silent failure, without an error report.
            unregister_name(MaybeName),
            Parent ! {nack, Ref, Error};
        {ok, ignore} ->
            unregister_name(MaybeName),
            Parent ! {nack, Ref, ignore};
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

loop_parent(Parent, true) -> Parent;
loop_parent(_Starter, false) -> self().

%% A caller that traps exits gets {'EXIT', Pid, Reason} through the link before
%% the 'DOWN' message; consume it, as OTP's proc_lib does.
flush_exit(Pid) ->
    unlink(Pid),
    receive {'EXIT', Pid, _} -> ok after 0 -> ok end.

loop(Parent, Mod, State) ->
    receive
        {'$gen_call', From, Request} ->
            case try_handle_call(Mod, Request, From, State) of
                {ok, {reply, Reply, NewState}} ->
                    reply(From, Reply),
                    loop(Parent, Mod, NewState);
                {ok, {reply, Reply, NewState, _Timeout}} ->
                    reply(From, Reply),
                    loop(Parent, Mod, NewState);
                {ok, {stop, Reason, Reply, NewState}} ->
                    %% OTP replies after cleanup, even when terminate/2 raises.
                    try do_terminate(Mod, Reason, NewState)
                    after reply(From, Reply)
                    end;
                Result ->
                    handle_common_reply(Result, Parent, Mod, Request, State)
            end;
        {'$gen_cast', Msg} = Cast ->
            handle_common_reply(try_dispatch(Mod, handle_cast, Msg, State),
                                Parent, Mod, Cast, State);
        {'EXIT', Parent, Reason} ->
            %% A server that traps exits stops with its parent's reason, as
            %% in OTP; one that does not is stopped by the link itself.
            do_terminate(Mod, Reason, State);
        Info ->
            handle_common_reply(try_dispatch(Mod, handle_info, Info, State),
                                Parent, Mod, Info, State)
    end.

%% As in OTP, a callback that raises or returns a value gen_server does not
%% accept stops the server through terminate/2, which gets the state from
%% before that callback ran.
handle_common_reply(Result, Parent, Mod, Msg, State) ->
    case Result of
        {ok, {noreply, NewState}} ->
            loop(Parent, Mod, NewState);
        {ok, {noreply, NewState, _Timeout}} ->
            loop(Parent, Mod, NewState);
        {ok, {stop, Reason, NewState}} ->
            do_terminate(Mod, Reason, NewState);
        {'EXIT', Class, Reason, Stacktrace} ->
            crash(Mod, Class, Reason, Stacktrace, State);
        {ok, BadReturn} ->
            bad_return(Mod, {bad_return_value, BadReturn}, Msg, State)
    end.

%% OTP logs this stop as an error once terminate/2 has returned. Natively an
%% exit prints nothing, so without this report a bad return would end the
%% server silently.
bad_return(Mod, Reason, Msg, State) ->
    terminate_callback(Mod, Reason, State),
    error_logger:error_msg(
      "** Generic server ~p terminating~n** Last message in was ~p~n"
      "** When Server state == ~p~n** Reason for termination ==~n** ~p~n",
      [server_name(), Msg, State, Reason]),
    exit(Reason).

%% Natively an unregistered process gets {registered_name, []} rather than
%% BEAM's [], so only an atom is a name.
server_name() ->
    case process_info(self(), registered_name) of
        {registered_name, Name} when is_atom(Name) -> Name;
        _ -> self()
    end.

%% The try stays out of loop/3 so that its recursive calls remain tail calls.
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

do_terminate(Mod, Reason, State) ->
    terminate_callback(Mod, Reason, State),
    case Reason of
        normal -> exit(normal);
        shutdown -> exit(shutdown);
        {shutdown, _} -> exit(Reason);
        _ -> exit(Reason)
    end.

%% As in OTP, terminate/2 gets {Reason, Stacktrace} after an error and Reason
%% after an exit. Raising the exception again keeps the callback's reason and
%% stack trace as the server's exit reason.
crash(Mod, Class, Reason, Stacktrace, State) ->
    terminate_callback(Mod, terminate_reason(Class, Reason, Stacktrace), State),
    erlang:raise(Class, Reason, Stacktrace).

terminate_reason(error, Reason, Stacktrace) -> {Reason, Stacktrace};
terminate_reason(exit, Reason, _Stacktrace) -> Reason.

%% terminate/2 is optional, as in OTP. Its value, returned or thrown, is
%% ignored, and an exception it raises ends the server with that exception.
terminate_callback(Mod, Reason, State) ->
    case is_exported(Mod, terminate, 2) of
        true ->
            try
                Mod:terminate(Reason, State)
            catch
                throw:_ -> ok
            end;
        false -> ok
    end.

is_exported(Mod, Function, Arity) ->
    lists:member({Function, Arity}, Mod:module_info(exports)).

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
    Ref = monitor(process, Pid),
    %% The callback holds the reply tag, and the flush below takes any
    %% five-tuple with the monitor reference second, so the two must differ.
    Tag = make_ref(),
    Pid ! {'$gen_call', {self(), Tag}, Request},
    receive
        {Tag, Reply} ->
            %% A server that stops right after replying may already have sent
            %% 'DOWN'; drop it, as OTP does.
            erlang:demonitor(Ref, [flush]),
            Reply;
        {'DOWN', Ref, process, _Pid, Reason} ->
            exit({Reason, {?MODULE, call, Args}})
    after Timeout ->
        erlang:demonitor(Ref, [flush]),
        exit({timeout, {?MODULE, call, Args}})
    end.

%% cast/2 — asynchronous message.
cast(ServerRef, Msg) ->
    Pid = resolve_name(ServerRef),
    Pid ! {'$gen_cast', Msg},
    ok.

%% reply/2 — send a reply to a caller (used in handle_call or deferred).
reply({Pid, Ref}, Reply) ->
    Pid ! {Ref, Reply},
    ok.

%% Resolve a name reference to a PID.
resolve_name(Pid) when is_pid(Pid) -> Pid;
resolve_name(Name) when is_atom(Name) -> whereis(Name);
resolve_name({local, Name}) -> whereis(Name);
resolve_name({global, _Name}) -> error(global_not_supported).

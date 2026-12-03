%% EXPECT: gen_server_thrown_return_ok
%% Regression: OTP's gen_server reads a value thrown by handle_call/3,
%% handle_cast/2, handle_info/2 or terminate/2 as that callback's return
%% value. A thrown {reply, ...} answers the caller, a thrown {noreply, ...}
%% keeps the server running with the new state, a thrown {stop, ...} stops it
%% through terminate/2, and a value thrown by terminate/2 is ignored like a
%% returned one. Before the fix, native Nera let the throw end the server with
%% {{nocatch, Value}, Stacktrace}. An error still ends the server.
%% Run this same fixture on native Nera and BEAM.
-module(gen_server_thrown_return).
-export([test/0]).
-export([init/1, handle_call/3, handle_cast/2, handle_info/2, terminate/2]).

test() ->
    {ok, Server} = gen_server:start(?MODULE, self(), []),
    Ref = monitor(process, Server),

    %% handle_call/3
    thrown_reply = gen_server:call(Server, {throw, {reply, thrown_reply, 1}}),
    1 = gen_server:call(Server, state),
    with_timeout = gen_server:call(Server,
                                   {throw, {reply, with_timeout, 2, infinity}}),
    2 = gen_server:call(Server, state),
    early = gen_server:call(Server, {reply_then_throw, early, {noreply, 3}}),
    3 = gen_server:call(Server, state),
    early_with_timeout = gen_server:call(
        Server, {reply_then_throw, early_with_timeout, {noreply, 4, infinity}}),
    4 = gen_server:call(Server, state),

    %% handle_cast/2
    ok = gen_server:cast(Server, {throw, {noreply, 5}}),
    5 = gen_server:call(Server, state),
    ok = gen_server:cast(Server, {throw, {noreply, 6, infinity}}),
    6 = gen_server:call(Server, state),

    %% handle_info/2
    Server ! {throw, {noreply, 7}},
    7 = gen_server:call(Server, state),
    Server ! {throw, {noreply, 8, infinity}},
    8 = gen_server:call(Server, state),

    no_messages(),
    exit(Server, kill),
    killed = down(Server, Ref),

    %% A thrown stop runs terminate/2 and ends the server with its reason.
    {CallStop, CallStopRef} = start_monitored(),
    stopped = gen_server:call(
        CallStop, {throw, {stop, {shutdown, call_with_reply}, stopped, 9}}),
    {terminated, {shutdown, call_with_reply}, 9} = terminated(CallStop),
    {shutdown, call_with_reply} = down(CallStop, CallStopRef),

    {CallNoReply, CallNoReplyRef} = start_monitored(),
    NoReplyRequest = {throw, {stop, {shutdown, call_without_reply}, 10}},
    {exit, {{shutdown, call_without_reply},
            {gen_server, call, [CallNoReply, NoReplyRequest]}}} =
        call_exit(CallNoReply, NoReplyRequest),
    {terminated, {shutdown, call_without_reply}, 10} = terminated(CallNoReply),
    {shutdown, call_without_reply} = down(CallNoReply, CallNoReplyRef),

    {CastStop, CastStopRef} = start_monitored(),
    ok = gen_server:cast(CastStop, {throw, {stop, {shutdown, cast}, 11}}),
    {terminated, {shutdown, cast}, 11} = terminated(CastStop),
    {shutdown, cast} = down(CastStop, CastStopRef),

    {InfoStop, InfoStopRef} = start_monitored(),
    InfoStop ! {throw, {stop, {shutdown, info}, 12}},
    {terminated, {shutdown, info}, 12} = terminated(InfoStop),
    {shutdown, info} = down(InfoStop, InfoStopRef),

    %% A value thrown by terminate/2 does not replace the stop reason.
    {TerminateThrow, TerminateThrowRef} = start_monitored(),
    ok = gen_server:cast(
        TerminateThrow,
        {throw, {stop, {shutdown, terminate}, throw_in_terminate}}),
    {terminated, {shutdown, terminate}, throw_in_terminate} =
        terminated(TerminateThrow),
    {shutdown, terminate} = down(TerminateThrow, TerminateThrowRef),

    %% Only a throw is a return value: an error still ends the server.
    {Crash, CrashRef} = start_monitored(),
    {exit, {{{badmatch, 2}, CallStack}, {gen_server, call, [Crash, crash]}}} =
        call_exit(Crash, crash),
    {{badmatch, 2}, CallStack} = down(Crash, CrashRef),
    true = lists:any(fun({M, F, A, _}) ->
        M =:= ?MODULE andalso F =:= handle_call andalso A =:= 3
    end, CallStack),
    %% BEAM also runs terminate/2 after a callback crash; the bundled
    %% gen_server does not, which this fixture does not cover.
    receive {terminated, Crash, _, _} -> ok after 0 -> ok end,

    no_messages(),
    io:format("gen_server_thrown_return_ok~n"),
    ok.

init(Test) ->
    put(test_process, Test),
    {ok, 0}.

handle_call({throw, Return}, _From, _State) ->
    throw(Return);
handle_call({reply_then_throw, Reply, Return}, From, _State) ->
    gen_server:reply(From, Reply),
    throw(Return);
handle_call(state, _From, State) ->
    {reply, State, State};
handle_call(crash, _From, State) ->
    1 = id(2),
    {reply, State, State}.

handle_cast({throw, Return}, _State) ->
    throw(Return).

handle_info({throw, Return}, _State) ->
    throw(Return).

terminate(Reason, State) ->
    get(test_process) ! {terminated, self(), Reason, State},
    case State of
        throw_in_terminate -> throw(ignored);
        _ -> ok
    end.

call_exit(Server, Request) ->
    try gen_server:call(Server, Request) of
        Reply -> {reply, Reply}
    catch
        exit:Reason -> {exit, Reason}
    end.

start_monitored() ->
    {ok, Server} = gen_server:start(?MODULE, self(), []),
    {Server, monitor(process, Server)}.

terminated(Server) ->
    receive
        {terminated, Server, Reason, State} -> {terminated, Reason, State}
    after 5000 ->
        error({terminate_not_run, Server})
    end.

down(Server, Ref) ->
    receive
        {'DOWN', Ref, process, Server, Reason} -> Reason
    after 5000 ->
        error({still_running, Server})
    end.

no_messages() ->
    receive
        Msg -> error({unexpected_message, Msg})
    after 0 -> ok
    end.

id(X) -> X.

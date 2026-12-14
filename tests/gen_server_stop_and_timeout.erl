%% EXPECT: gen_server_stop_and_timeout_ok
%% OTP parity: a stop reply follows terminate/2, even if cleanup exits.
%% call/2 and call/3 report the original arguments on timeout or server exit,
%% and neither a start, a reply nor a timeout leaves a monitor or 'DOWN'.
%% A message a callback builds on the reply tag survives the call.
%% NERA-573: finite calls revoke the reply alias before reporting timeout.
-module(gen_server_stop_and_timeout).
-export([test/0, init/1, handle_call/3, handle_cast/2, terminate/2]).

test() ->
    live_server_leaves_no_monitor(),
    tagged_message_survives_call(),
    stop_reply_order(),
    stop_reply_when_cleanup_exits(),
    call_timeout(),
    call2_timeout_and_late_reply(),
    call_server_stops(),
    on_time_replies(),
    finite_self_call(),
    repeated_late_replies(),
    io:format("gen_server_stop_and_timeout_ok~n"),
    ok.

live_server_leaves_no_monitor() ->
    {ok, Server} = gen_server:start(?MODULE, idle, []),
    {monitors, []} = process_info(self(), monitors),
    pong = gen_server:call(Server, ping),
    {monitors, []} = process_info(self(), monitors),
    true = is_process_alive(Server),
    Ref = monitor(process, Server),
    ok = gen_server:cast(Server, stop),
    normal = down(Server, Ref),
    io:format("start and reply leave no monitor on a live server~n").

%% The server stops right after replying, so its 'DOWN' can be queued when the
%% caller cleans up the call.
tagged_message_survives_call() ->
    {ok, Server} = gen_server:start(?MODULE, idle, []),
    Ref = monitor(process, Server),
    ok = gen_server:call(Server, note_then_stop),
    receive {note, _Tag, a, b, c} -> ok after 0 -> error(tagged_message_lost) end,
    normal = down(Server, Ref),
    receive Message -> error({unexpected_message, Message}) after 0 -> ok end,
    io:format("a message built on the reply tag survives the call~n").

stop_reply_order() ->
    {ok, Server} = gen_server:start(?MODULE, idle, []),
    Ref = monitor(process, Server),
    Tag = make_ref(),
    %% Read both messages in mailbox order. call/3 selects the reply by tag
    %% and would hide the ordering if both messages were already queued.
    Server ! {'$gen_call', {self(), Tag}, {stop, normal}},
    receive
        {terminated, Server, normal} -> ok;
        {Tag, stopped} -> error(reply_before_terminate)
    after 5000 -> error(terminate_not_run)
    end,
    receive {Tag, stopped} -> ok after 5000 -> error(no_stop_reply) end,
    normal = down(Server, Ref),
    io:format("terminate before stop reply~n").

stop_reply_when_cleanup_exits() ->
    {ok, Server} = gen_server:start(?MODULE, idle, []),
    Ref = monitor(process, Server),
    stopped = gen_server:call(Server, {stop, {exit, {shutdown, cleanup_failed}}}, 5000),
    receive {terminated, Server, normal} -> ok after 0 -> error(early_stop_reply) end,
    {shutdown, cleanup_failed} = down(Server, Ref),
    io:format("stop reply kept when terminate exits~n").

call_timeout() ->
    Name = gen_server_stop_and_timeout_fixture,
    {ok, Server} = gen_server:start({local, Name}, ?MODULE, idle, []),
    Timeout = 50,
    Request = {defer, self()},
    Keep = make_ref(),
    self() ! {keep, first, Keep},
    self() ! {keep, second, Keep},
    {exit, {timeout, {gen_server, call, [Name, Request, Timeout]}}} =
        call_result(Name, Request, Timeout),
    {monitors, []} = process_info(self(), monitors),
    receive First -> {keep, first, Keep} = First after 0 -> error(unrelated_message_lost) end,
    receive Second -> {keep, second, Keep} = Second after 0 -> error(unrelated_message_lost) end,
    receive {request_seen, Server} -> ok after 5000 -> error(request_not_seen) end,
    Ref = monitor(process, Server),
    ok = gen_server:cast(Server, stop),
    normal = down(Server, Ref),
    receive
        {'DOWN', _, process, Server, _} = Down -> error({stray_call_down, Down})
    after 0 -> ok
    end,
    io:format("call/3 timeout includes original arguments and leaves no DOWN~n").

call2_timeout_and_late_reply() ->
    {ok, Server} = gen_server:start(?MODULE, idle, []),
    Request = {defer_reply, self()},
    {exit, {timeout, {gen_server, call, [Server, Request]}}} =
        try gen_server:call(Server, Request) of
            Reply -> {reply, Reply}
        catch
            exit:Reason -> {exit, Reason}
        end,
    {monitors, []} = process_info(self(), monitors),
    From = receive {deferred, Server, Deferred} -> Deferred
           after 5000 -> error(request_not_seen)
           end,
    %% The server sends the late reply before 'replied', so a reply that is
    %% delivered at all is already queued when 'replied' arrives.
    ok = gen_server:cast(Server, {reply_late, From}),
    receive {replied, Server} -> ok after 5000 -> error(late_reply_not_sent) end,
    {_, Tag} = From,
    receive {Tag, late} -> error(late_reply_delivered) after 0 -> ok end,
    Ref = monitor(process, Server),
    ok = gen_server:cast(Server, stop),
    normal = down(Server, Ref),
    receive Message -> error({unexpected_message, Message}) after 0 -> ok end,
    io:format("call/2 timeout keeps two arguments and drops the late reply~n").

call_server_stops() ->
    {ok, Server} = gen_server:start(?MODULE, idle, []),
    Timeout = 5000,
    Request = stop_without_reply,
    {exit, {{shutdown, no_reply}, {gen_server, call, [Server, Request, Timeout]}}} =
        call_result(Server, Request, Timeout),
    io:format("call/3 server exit includes original arguments~n").

on_time_replies() ->
    Name = gen_server_stop_and_timeout_fixture,
    {ok, Server} = gen_server:start({local, Name}, ?MODULE, idle, []),
    pong = gen_server:call(Name, ping, 5000),
    pong = gen_server:call(Server, ping, infinity),
    Caller = self(),
    {Worker, Monitor} = spawn_monitor(fun() ->
        Reply = gen_server:call(Server, {hold_reply, Caller}, 5000),
        Caller ! {deferred_reply, self(), Reply}
    end),
    receive
        {holding_reply, Server, Worker, [alias | Ref]} when is_reference(Ref) -> ok
    after 5000 -> error(deferred_call_not_held)
    end,
    ok = gen_server:cast(Server, release_reply),
    receive {replied, Server} -> ok after 5000 -> error(deferred_reply_not_sent) end,
    receive {deferred_reply, Worker, released} -> ok after 5000 -> error(deferred_reply_lost) end,
    normal = down(Worker, Monitor),
    stop_server(Server),
    io:format("named, infinite and synchronized deferred calls return on time~n").

finite_self_call() ->
    Pid = self(),
    {exit, {calling_self, {gen_server, call, [Pid, ping, 0]}}} = call_result(Pid, ping, 0),
    receive Message -> error({self_call_sent, Message}) after 0 -> ok end,
    io:format("finite self-call exits without sending~n").

repeated_late_replies() ->
    {ok, Server} = gen_server:start(?MODULE, idle, []),
    {monitors, []} = process_info(self(), monitors),
    {monitored_by, []} = process_info(Server, monitored_by),
    late_replies(Server, 100),
    pong = gen_server:call(Server, ping, 5000),
    stop_server(Server),
    io:format("100 late replies leave no mail or monitors; the next call succeeds~n").

late_replies(_Server, 0) -> ok;
late_replies(Server, Count) ->
    Caller = self(),
    Request = {hold_reply, Caller},
    {exit, {timeout, {gen_server, call, [Server, Request, 0]}}} = call_result(Server, Request, 0),
    receive {holding_reply, Server, Caller, _} -> ok after 5000 -> error(late_call_not_held) end,
    ok = gen_server:cast(Server, release_reply),
    %% Same sender as the reply: if the send was admitted it precedes the ack.
    receive {replied, Server} -> ok after 5000 -> error(late_reply_not_sent) end,
    {messages, []} = process_info(self(), messages),
    {monitors, []} = process_info(self(), monitors),
    {monitored_by, []} = process_info(Server, monitored_by),
    late_replies(Server, Count - 1).

stop_server(Server) ->
    Ref = monitor(process, Server),
    ok = gen_server:cast(Server, stop),
    normal = down(Server, Ref).

call_result(Server, Request, Timeout) ->
    try gen_server:call(Server, Request, Timeout) of
        Reply -> {reply, Reply}
    catch
        exit:Reason -> {exit, Reason}
    end.

down(Server, Ref) ->
    receive
        {'DOWN', Ref, process, Server, Reason} -> Reason
    after 5000 -> error(server_did_not_stop)
    end.

init(State) -> {ok, State}.

handle_call({stop, Action}, {Caller, _Tag}, idle) ->
    {stop, normal, stopped, {cleanup, Caller, Action}};
handle_call(note_then_stop, {Caller, Tag}, idle) ->
    Caller ! {note, Tag, a, b, c},
    {stop, normal, ok, idle};
handle_call(ping, _From, idle) ->
    {reply, pong, idle};
handle_call({defer_reply, Caller}, From, idle) ->
    Caller ! {deferred, self(), From},
    {noreply, idle};
handle_call({defer, Caller}, _From, idle) ->
    Caller ! {request_seen, self()},
    {noreply, idle};
handle_call({hold_reply, Observer}, {Caller, Tag} = From, idle) ->
    Observer ! {holding_reply, self(), Caller, Tag},
    {noreply, {held, Observer, From}};
handle_call(stop_without_reply, _From, idle) ->
    {stop, {shutdown, no_reply}, idle}.

handle_cast({reply_late, {Caller, _Tag} = From}, State) ->
    gen_server:reply(From, late),
    Caller ! {replied, self()},
    {noreply, State};
handle_cast(release_reply, {held, Observer, From}) ->
    ok = gen_server:reply(From, released),
    Observer ! {replied, self()},
    {noreply, idle};
handle_cast(stop, State) -> {stop, normal, State}.

terminate(Reason, {cleanup, Caller, Action}) ->
    Caller ! {terminated, self(), Reason},
    case Action of
        normal -> ok;
        {exit, ExitReason} -> exit(ExitReason)
    end;
terminate(_Reason, idle) -> ok.

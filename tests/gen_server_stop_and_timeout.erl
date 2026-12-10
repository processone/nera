%% EXPECT: gen_server_stop_and_timeout_ok
%% OTP parity: a stop reply follows terminate/2, even if cleanup exits.
%% call/3 reports the original arguments on timeout or server exit, and a
%% timeout leaves no call 'DOWN'.
-module(gen_server_stop_and_timeout).
-export([test/0, init/1, handle_call/3, handle_cast/2, terminate/2]).

test() ->
    stop_reply_order(),
    stop_reply_when_cleanup_exits(),
    call_timeout(),
    call_server_stops(),
    io:format("gen_server_stop_and_timeout_ok~n"),
    ok.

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
    self() ! {keep, Keep},
    {exit, {timeout, {gen_server, call, [Name, Request, Timeout]}}} =
        call_result(Name, Request, Timeout),
    {monitors, []} = process_info(self(), monitors),
    receive {keep, Keep} -> ok after 0 -> error(unrelated_message_lost) end,
    receive {request_seen, Server} -> ok after 5000 -> error(request_not_seen) end,
    Ref = monitor(process, Server),
    ok = gen_server:cast(Server, stop),
    normal = down(Server, Ref),
    receive
        {'DOWN', _, process, Server, _} = Down -> error({stray_call_down, Down})
    after 0 -> ok
    end,
    io:format("call/3 timeout includes original arguments and leaves no DOWN~n").

call_server_stops() ->
    {ok, Server} = gen_server:start(?MODULE, idle, []),
    Timeout = 5000,
    Request = stop_without_reply,
    {exit, {{shutdown, no_reply}, {gen_server, call, [Server, Request, Timeout]}}} =
        call_result(Server, Request, Timeout),
    io:format("call/3 server exit includes original arguments~n").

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
handle_call({defer, Caller}, _From, idle) ->
    Caller ! {request_seen, self()},
    {noreply, idle};
handle_call(stop_without_reply, _From, idle) ->
    {stop, {shutdown, no_reply}, idle}.

handle_cast(stop, State) -> {stop, normal, State}.

terminate(Reason, {cleanup, Caller, Action}) ->
    Caller ! {terminated, self(), Reason},
    case Action of
        normal -> ok;
        {exit, ExitReason} -> exit(ExitReason)
    end;
terminate(_Reason, idle) -> ok.

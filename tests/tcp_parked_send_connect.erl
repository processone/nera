-module(tcp_parked_send_connect).
-export([test/0]).

%% EXPECT: tcp_parked_send_connect_ok
%% Sends waiting for peers that do not read, and connects waiting for an
%% answer, must not use up what serves the other sockets: while they wait, an
%% echo server still accepts and echoes a new client, and each send and
%% connect then ends as it would alone. Windows once held a worker of a pool
%% of at most four for every waiting send and connect, so the server stopped
%% answering once four of them waited.
test() ->
    Self = self(),
    {Pid, Ref} = spawn_monitor(fun () -> Self ! {served, scenario()} end),
    receive
        {served, ok} ->
            receive {'DOWN', Ref, process, Pid, _} -> ok end,
            io:format("tcp_parked_send_connect_ok~n");
        {'DOWN', Ref, process, Pid, Reason} ->
            erlang:error({scenario_failed, Reason})
    after 25000 ->
        erlang:error(stalled)
    end,
    halt(0).

scenario() ->
    {ok, Echo} = gen_tcp:listen(0, [{ip, {127,0,0,1}}, binary, {active, false}]),
    {ok, EchoPort} = inet:port(Echo),
    spawn_link(fun () -> acceptor(Echo) end),
    ok = echoed(EchoPort, <<"before">>),
    Stalled = [stall(N) || N <- lists:seq(1, 16)],
    ok = echoed(EchoPort, <<"while sends wait">>),
    ok = slow_connects(EchoPort),
    lists:foreach(fun drain/1, Stalled),
    ok = echoed(EchoPort, <<"after">>).

%% A socket whose peer does not read, with a send waiting on it. Windows takes
%% a whole send while the socket's buffer has room, so the sender sends far
%% more than its buffers hold, and one of its sends waits. The buffers stay
%% above loopback's segment size: a read that frees less than a segment sends
%% the writer no window update, which then waits for a probe that backs off.
stall(N) ->
    Opts = [binary, {active, false}],
    {ok, Listener} = gen_tcp:listen(0, [{ip, {127,0,0,1}}, {recbuf, 262144} | Opts]),
    {ok, Port} = inet:port(Listener),
    {ok, Client} = gen_tcp:connect({127,0,0,1}, Port, [{sndbuf, 262144} | Opts]),
    {ok, Peer} = gen_tcp:accept(Listener),
    ok = gen_tcp:close(Listener),
    Chunks = [binary:copy(<<N:16, I:16, "a send that waits for its peer">>, 64 * 1024 div 34)
              || I <- lists:seq(1, 32)],
    Parent = self(),
    Sender = spawn_link(fun () ->
                 Parent ! {sent, self(), [gen_tcp:send(Client, Chunk) || Chunk <- Chunks]}
             end),
    ok = await_waiting(Sender, erlang:monotonic_time(millisecond) + 5000),
    {Sender, Client, Peer, iolist_to_binary(Chunks)}.

await_waiting(Sender, Deadline) ->
    case process_info(Sender, status) of
        {status, waiting} -> ok;
        undefined -> erlang:error(send_finished_before_peer_read);
        _ ->
            case erlang:monotonic_time(millisecond) >= Deadline of
                true -> erlang:error(send_did_not_wait);
                false -> await_waiting(Sender, Deadline)
            end
    end.

%% The peer reads every send whole, and their sender is answered.
drain({Sender, Client, Peer, Payload}) ->
    case gen_tcp:recv(Peer, byte_size(Payload), 10000) of
        {ok, Payload} -> ok;
        {ok, _} -> erlang:error(sent_bytes_changed);
        Other -> erlang:error({drain_failed, Other})
    end,
    receive
        {sent, Sender, Results} ->
            [] = [Result || Result <- Results, Result =/= ok]
    after 5000 -> erlang:error(send_not_answered)
    end,
    ok = gen_tcp:close(Client),
    ok = gen_tcp:close(Peer).

%% Unix refuses a connect to a closed loopback port at once; Windows retries
%% it and refuses it about two seconds later. Where it is that slow, the
%% server must answer while all the connects still wait, and every connect
%% then answers the refusal. Half of them connect to a name, which is looked
%% up first.
slow_connects(EchoPort) ->
    Closed = closed_port(),
    Started = erlang:monotonic_time(millisecond),
    {error, econnrefused} = gen_tcp:connect({127,0,0,1}, Closed, [binary]),
    Slow = erlang:monotonic_time(millisecond) - Started >= 500,
    Parent = self(),
    Connects = [{Address, spawn_link(fun () ->
                    Parent ! {connected, self(), gen_tcp:connect(Address, Closed, [binary], 10000)}
                end)}
                || Address <- [{127,0,0,1}, "localhost", {127,0,0,1}, "localhost",
                               {127,0,0,1}, "localhost", {127,0,0,1}, "localhost"]],
    ok = echoed(EchoPort, <<"while connects wait">>),
    case Slow of
        true ->
            [] = [Address || {Address, Connect} <- Connects, answered(Connect)];
        false ->
            ok
    end,
    lists:foreach(
        fun ({Address, Connect}) ->
            receive
                {connected, Connect, {error, econnrefused}} -> ok;
                %% A name can resolve to an address the host cannot use, such
                %% as ::1 without IPv6, and the last address's error is the
                %% answer.
                {connected, Connect, {error, _}} when is_list(Address) -> ok;
                {connected, Connect, Result} -> erlang:error({connect_result, Address, Result})
            after 15000 -> erlang:error({connect_not_answered, Address})
            end
        end,
        Connects).

answered(Connect) ->
    receive
        {connected, Connect, _} = Answer -> self() ! Answer, true
    after 0 -> false
    end.

closed_port() ->
    {ok, Listener} = gen_tcp:listen(0, [{ip, {127,0,0,1}}]),
    {ok, Port} = inet:port(Listener),
    ok = gen_tcp:close(Listener),
    Port.

echoed(Port, Message) ->
    {ok, Socket} = gen_tcp:connect({127,0,0,1}, Port, [binary, {active, false}], 5000),
    ok = gen_tcp:send(Socket, Message),
    case gen_tcp:recv(Socket, byte_size(Message), 5000) of
        {ok, Message} -> gen_tcp:close(Socket);
        Other -> erlang:error({no_echo, Message, Other})
    end.

%% The acceptor and the echoers end quietly when the scenario's sockets close;
%% a failure while it runs shows as a missing echo on the client side.
acceptor(Listener) ->
    case gen_tcp:accept(Listener) of
        {ok, Socket} ->
            Echoer = spawn(fun () -> receive {socket, S} -> echo_loop(S) end end),
            ok = gen_tcp:controlling_process(Socket, Echoer),
            Echoer ! {socket, Socket},
            acceptor(Listener);
        {error, _} ->
            ok
    end.

echo_loop(Socket) ->
    case gen_tcp:recv(Socket, 0) of
        {ok, Data} ->
            ok = gen_tcp:send(Socket, Data),
            echo_loop(Socket);
        {error, _} ->
            ok
    end.

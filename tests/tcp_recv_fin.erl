%% SKIP: runs separately on native builds with the socket reactor
%% A clean peer FIN must look closed to raw passive recv/2, as on BEAM.
-module(tcp_recv_fin).
-export([test/0]).

test() ->
    Queued = with_pair(fun queued_fin/2),
    Waiting = with_pair(fun waiting_fin/2),
    io:format("FIN at poll: ~w~nFIN during recv: ~w~n", [Queued, Waiting]),
    {error, closed} = Queued,
    {error, closed} = Waiting,
    io:format("tcp_recv_fin_ok~n"),
    ok.

queued_fin(Socket, Peer) ->
    ok = gen_tcp:close(Peer),
    %% Closing the peer can return before its FIN is readable. A zero-timeout
    %% poll observes EOF without ever going through a waiting reader.
    await_fin(Socket, erlang:monotonic_time(millisecond) + 2000).

await_fin(Socket, Deadline) ->
    case gen_tcp:recv(Socket, 0, 0) of
        {error, timeout} ->
            case erlang:monotonic_time(millisecond) >= Deadline of
                true -> erlang:error(fin_did_not_arrive);
                false ->
                    receive
                    after
                        1 -> ok
                    end,
                    await_fin(Socket, Deadline)
            end;
        Result -> Result
    end.

waiting_fin(Socket, Peer) ->
    Parent = self(),
    Reader = spawn_link(fun () -> Parent ! {recv_result, self(), gen_tcp:recv(Socket, 0)}
            end),
    %% The child has no other wait that can be observed before recv.
    ok = await_waiting(Reader, erlang:monotonic_time(millisecond) + 2000),
    ok = gen_tcp:close(Peer),
    receive
        {recv_result, Reader, Result} -> Result
    after
        2000 -> erlang:error(recv_did_not_wake_on_fin)
    end.

await_waiting(Reader, Deadline) ->
    case process_info(Reader, status) of
        {status, waiting} -> ok;
        _ ->
            case erlang:monotonic_time(millisecond) >= Deadline of
                true -> erlang:error(reader_did_not_wait);
                false ->
                    receive
                    after
                        1 -> ok
                    end,
                    await_waiting(Reader, Deadline)
            end
    end.

with_pair(Fun) ->
    Opts = [binary, {active, false}, {packet, raw}],
    {ok, Listener} = gen_tcp:listen(0, [{ip, {127,0,0,1}} | Opts]),
    {ok, Port} = inet:port(Listener),
    {ok, Peer} = gen_tcp:connect({127, 0, 0, 1}, Port, Opts),
    {ok, Socket} = gen_tcp:accept(Listener),
    ok = gen_tcp:close(Listener),
    try
        Fun(Socket, Peer)
    after
        gen_tcp:close(Peer),
        gen_tcp:close(Socket)
    end.

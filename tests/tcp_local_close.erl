%% SKIP: runs separately on native builds with the socket reactor
%% NERA-644: local close must finish parked exact receives and sends while the peer stays open.
-module(tcp_local_close).
-export([test/0]).

test() ->
    Recv = with_pair(fun close_exact_receive/2),
    Send = with_pair(fun close_send/2),
    io:format("Exact receive after local close: ~w~nSend after local close: ~w~n", [Recv, Send]),
    {{error, closed}, {error, closed}} = {Recv, Send},
    io:format("tcp_local_close_ok~n"),
    ok.

close_exact_receive(Socket, Peer) ->
    ok = gen_tcp:send(Peer, <<"HTTP/1.1 ">>),
    Length = byte_size(<<"HTTP/1.1 200 OK\r\n">>),
    Read = fun () -> gen_tcp:recv(Socket, Length, 10000)
        end,
    close_while_parked(Socket, Read, fun () -> ok
    end).

close_send(Socket, Peer) ->
    Record = <<"field=account&state=enabled\r\n">>,
    Payload = binary:copy(Record, 600000),
    Write = fun () -> gen_tcp:send(Socket, Payload)
        end,
    ConfirmProgress = fun () ->
            %% Confirm that bytes moved without draining the export and unblocking the send.
            {ok, Record} = gen_tcp:recv(Peer, byte_size(Record), 2000),
            ok
        end,
    close_while_parked(Socket, Write, ConfirmProgress).

close_while_parked(Socket, Operation, BeforeClose) ->
    Parent = self(),
    Worker = spawn(fun () -> Parent ! {result, self(), Operation()}
            end),
    try
        ok = BeforeClose(),
        ok = await_parked(Worker, erlang:monotonic_time(millisecond) + 3000),
        ok = gen_tcp:close(Socket),
        receive
            {result, Worker, Result} -> Result
        after
            2000 -> did_not_resume
        end
    after
        exit(Worker, kill)
    end.

await_parked(Worker, Deadline) ->
    case process_info(Worker, status) of
        {status, waiting} -> ok;
        undefined -> erlang:error(operation_finished_before_close);
        _ ->
            case erlang:monotonic_time(millisecond) >= Deadline of
                true -> erlang:error(operation_did_not_park);
                false -> await_parked(Worker, Deadline)
            end
    end.

with_pair(Run) ->
    Options = [binary, {active, false}, {packet, raw}],
    {ok, Listener} = gen_tcp:listen(0, [{ip, {127,0,0,1}} | Options]),
    {ok, Port} = inet:port(Listener),
    {ok, Peer} = gen_tcp:connect({127, 0, 0, 1}, Port, Options),
    {ok, Socket} = gen_tcp:accept(Listener),
    ok = gen_tcp:close(Listener),
    try
        Run(Socket, Peer)
    after
        gen_tcp:close(Socket),
        gen_tcp:close(Peer)
    end.

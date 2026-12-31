%% SKIP: runs separately on native builds with the socket reactor
%% A send waiting for a peer that does not read keeps its wait when another
%% process receives or sends on the same socket, as on OTP: the receive gets
%% the peer's bytes at once, a newer send's bytes follow the first send's, a
%% send deadline answers only its own send, and every caller gets an answer.
-module(tcp_parked_send).
-export([test/0]).

-define(SEND_TIMEOUT, 1500).

test() ->
    Receive = with_pair(fun receive_beside_send/2, []),
    Send = with_pair(fun send_behind_send/2, []),
    Deadline = with_pair(fun send_deadline_beside_receive/2, [{send_timeout, ?SEND_TIMEOUT}]),
    io:format("Receive beside send: ~w~nSend behind send: ~w~nSend deadline beside receive: ~w~n",
        [Receive, Send, Deadline]),
    {ok, ok, ok} = {Receive, Send, Deadline},
    io:format("tcp_parked_send_ok~n"),
    ok.

%% A reader's receive is answered while the writer's send still waits, and
%% the writer finishes once the peer reads.
receive_beside_send(Socket, Peer) ->
    Record = <<"field=account&state=enabled\r\n">>,
    Payload = payload(Record),
    %% Two sends, so the writer waits on OTP too, whose first send queues.
    Writer = start(fun () ->
            ok = gen_tcp:send(Socket, Payload),
            gen_tcp:send(Socket, Payload)
        end),
    ok = moved(Peer, Writer, Record),
    Reader = start(fun () -> gen_tcp:recv(Socket, 4, 10000) end),
    ok = await_parked(Reader),
    ok = gen_tcp:send(Peer, <<"ping">>),
    {reader, {ok, <<"ping">>}} = {reader, result(Reader)},
    {writer, waiting} = {writer, result(Writer, 0)},
    {stream, ok} = {stream, read(Peer, [after_record(Payload, Record), Payload])},
    {writer, ok} = {writer, result(Writer)},
    [Worker ! stop || Worker <- [Writer, Reader]],
    ok.

%% A second writer's send waits behind the first one's, and the peer reads
%% each send whole, the first one's bytes first.
send_behind_send(Socket, Peer) ->
    Record = <<"field=account&state=enabled\r\n">>,
    First = payload(Record),
    Second = payload(<<"field=session&state=expired\r\n">>),
    Writer1 = start(fun () -> gen_tcp:send(Socket, First) end),
    ok = moved(Peer, Writer1, Record),
    Writer2 = start(fun () -> gen_tcp:send(Socket, Second) end),
    ok = await_parked(Writer2),
    {writer2, waiting} = {writer2, result(Writer2, 200)},
    {stream, ok} = {stream, read(Peer, [after_record(First, Record), Second])},
    {writer1, ok} = {writer1, result(Writer1)},
    {writer2, ok} = {writer2, result(Writer2)},
    [Worker ! stop || Worker <- [Writer1, Writer2]],
    ok.

%% The writer's send_timeout answers its send with a timeout; the reader
%% waiting beside it keeps waiting and gets the peer's next bytes. The
%% writer reports when its blocked send began, so the overlap is read from
%% the clocks, not from whether its answer has been delivered yet.
send_deadline_beside_receive(Socket, Peer) ->
    Record = <<"field=receipt&state=pending\r\n">>,
    Payload = payload(Record),
    Writer = start(fun () -> send_until_error(Socket, Payload) end),
    ok = moved(Peer, Writer, Record),
    Reader = start(fun () -> gen_tcp:recv(Socket, 4, 10000) end),
    ok = await_parked(Reader),
    Parked = erlang:monotonic_time(millisecond),
    {writer, {{error, timeout}, Began}} = {writer, result(Writer)},
    {overlap, true} = {overlap, Parked < Began + ?SEND_TIMEOUT},
    {reader, waiting} = {reader, result(Reader, 200)},
    ok = gen_tcp:send(Peer, <<"late">>),
    {reader, {ok, <<"late">>}} = {reader, result(Reader)},
    [Worker ! stop || Worker <- [Writer, Reader]],
    ok.

send_until_error(Socket, Payload) ->
    Began = erlang:monotonic_time(millisecond),
    case gen_tcp:send(Socket, Payload) of
        ok -> send_until_error(Socket, Payload);
        Error -> {Error, Began}
    end.

%% More than the loopback socket buffers hold, so a send waits for the peer.
payload(Record) ->
    binary:copy(Record, 600000).

after_record(Payload, Record) ->
    binary:part(Payload, byte_size(Record), byte_size(Payload) - byte_size(Record)).

%% The writer's first record reaches the peer, so its send has started, and
%% the writer then waits with the socket full. Reading one record opens no
%% room for the writer: the peer's window grows only by larger steps.
moved(Peer, Writer, Record) ->
    ok = await_parked(Writer),
    {first_record, {ok, Record}} = {first_record, gen_tcp:recv(Peer, byte_size(Record), 2000)},
    await_parked(Writer).

%% The peer reads exactly these bytes, in this order.
read(Peer, Expected) ->
    drain(Peer, iolist_to_binary(Expected)).

drain(_Peer, <<>>) -> ok;
drain(Peer, Expected) ->
    case gen_tcp:recv(Peer, 0, 2000) of
        {ok, Bytes} ->
            Size = byte_size(Bytes),
            case Expected of
                <<Bytes:Size/binary, Rest/binary>> -> drain(Peer, Rest);
                _ -> {differs, byte_size(Expected), left}
            end;
        Error -> {Error, byte_size(Expected), left}
    end.

%% The caller stays alive after its answer until it is told to stop. Linked,
%% so a caller still waiting ends with a failed check.
start(Operation) ->
    Parent = self(),
    spawn_link(fun () ->
            Parent ! {result, self(), Operation()},
            receive stop -> ok end
        end).

result(Worker) ->
    result(Worker, 2000).

result(Worker, Timeout) ->
    receive
        {result, Worker, Result} -> Result
    after
        Timeout -> waiting
    end.

await_parked(Worker) ->
    await_parked(Worker, erlang:monotonic_time(millisecond) + 3000).

await_parked(Worker, Deadline) ->
    case process_info(Worker, status) of
        {status, waiting} -> ok;
        undefined -> erlang:error(operation_ended);
        _ ->
            case erlang:monotonic_time(millisecond) >= Deadline of
                true -> erlang:error(operation_did_not_park);
                false -> await_parked(Worker, Deadline)
            end
    end.

%% The peer closes first: OTP's close waits for queued bytes to reach a peer
%% that still reads.
with_pair(Run, SocketOptions) ->
    Options = [binary, {active, false}, {packet, raw}],
    {ok, Listener} = gen_tcp:listen(0, [{ip, {127,0,0,1}} | SocketOptions ++ Options]),
    {ok, Port} = inet:port(Listener),
    {ok, Peer} = gen_tcp:connect({127, 0, 0, 1}, Port, Options),
    {ok, Socket} = gen_tcp:accept(Listener),
    ok = gen_tcp:close(Listener),
    try
        Run(Socket, Peer)
    after
        gen_tcp:close(Peer),
        gen_tcp:close(Socket)
    end.

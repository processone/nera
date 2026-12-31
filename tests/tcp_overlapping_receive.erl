%% SKIP: runs separately on native builds with the socket reactor
%% A waiting passive receive whose wait a newer receive on the same socket
%% takes returns {error, eintr}; its prefix stays on the socket. A send that
%% parks beside it leaves it its wait, as on OTP. The socket's descriptor
%% closes at a local close once every caller has its answer.
-module(tcp_overlapping_receive).
-export([test/0]).

test() ->
    Receive = with_pair(fun receive_after_receive/2),
    Send = with_pair(fun send_after_receive/2),
    Retry = with_pair(fun retry_after_interruption/2),
    io:format("Receive after receive: ~w~nSend after receive: ~w~nRetry after interruption: ~w~n",
        [Receive, Send, Retry]),
    {ok, ok, ok} = {Receive, Send, Retry},
    io:format("tcp_overlapping_receive_ok~n"),
    ok.

%% The newer receive runs and gets the first one's prefix.
receive_after_receive(Socket, Peer) ->
    First = park(fun () -> gen_tcp:recv(Socket, 4, 10000) end, Peer),
    Second = start(fun () -> gen_tcp:recv(Socket, 4, 10000) end),
    {first, {error, eintr}} = {first, result(First)},
    ok = gen_tcp:send(Peer, <<"cd">>),
    {second, {ok, <<"abcd">>}} = {second, result(Second)},
    closes(Socket, Peer, [First, Second]).

%% A send that parks leaves the receive waiting beside it, holding its
%% prefix; the receive completes with the peer's next bytes, and the send once
%% the peer reads. The peer's read of the first record shows the send started.
send_after_receive(Socket, Peer) ->
    First = park(fun () -> gen_tcp:recv(Socket, 4, 10000) end, Peer),
    Record = <<"field=account&state=enabled\r\n">>,
    Payload = binary:copy(Record, 600000),
    Writer = start(fun () -> gen_tcp:send(Socket, Payload) end),
    ok = await_parked(Writer),
    {first_record, {ok, Record}} = {first_record, gen_tcp:recv(Peer, byte_size(Record), 2000)},
    ok = await_parked(Writer),
    {first, did_not_resume} = {first, result(First, 200)},
    ok = gen_tcp:send(Peer, <<"cd">>),
    {first, {ok, <<"abcd">>}} = {first, result(First)},
    ok = drain(Peer, byte_size(Payload) - byte_size(Record)),
    {writer, ok} = {writer, result(Writer)},
    closes(Socket, Peer, [First, Writer]).

%% The interrupted caller's retry takes the wait back from the newer receive,
%% whose prefix it reads at once, well before its deadline.
retry_after_interruption(Socket, Peer) ->
    First = park(fun () -> gen_tcp:recv(Socket, 4, 10000) end, Peer),
    Second = start(fun () -> gen_tcp:recv(Socket, 4, 10000) end),
    {first, {error, eintr}} = {first, result(First)},
    ok = await_parked(Second),
    Start = erlang:monotonic_time(millisecond),
    Retry = gen_tcp:recv(Socket, 2, 5000),
    Elapsed = erlang:monotonic_time(millisecond) - Start,
    {retry, {ok, <<"ab">>}, true} = {retry, Retry, Elapsed < 2000},
    {second, {error, eintr}} = {second, result(Second)},
    closes(Socket, Peer, [First, Second]).

%% A receive waiting with the prefix `ab`.
park(Operation, Peer) ->
    ok = gen_tcp:send(Peer, <<"ab">>),
    timer:sleep(20),
    Waiter = start(Operation),
    ok = await_parked(Waiter),
    Waiter.

%% The local close reaches the peer, and both descriptors close while the
%% callers live on: none of them still holds the socket once it has its
%% answer. A close shuts the connection down at once; the descriptor closes
%% when the last hold on the socket goes.
closes(Socket, Peer, Workers) ->
    Open = open_descriptors(),
    ok = gen_tcp:close(Socket),
    {peer, {error, closed}} = {peer, gen_tcp:recv(Peer, 0, 2000)},
    ok = gen_tcp:close(Peer),
    Deadline = erlang:monotonic_time(millisecond) + 2000,
    {descriptors, ok} = {descriptors, await_descriptors(Open - 2, Deadline)},
    [Worker ! stop || Worker <- Workers],
    ok.

open_descriptors() ->
    {ok, Names} = file:list_dir("/dev/fd"),
    length(Names).

await_descriptors(Expected, Deadline) ->
    Open = open_descriptors(),
    case Open =< Expected of
        true -> ok;
        false ->
            case erlang:monotonic_time(millisecond) >= Deadline of
                true -> {open, Open, expected, Expected};
                false ->
                    timer:sleep(10),
                    await_descriptors(Expected, Deadline)
            end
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
        Timeout -> did_not_resume
    end.

drain(_Peer, 0) -> ok;
drain(Peer, Left) ->
    {ok, Bytes} = gen_tcp:recv(Peer, 0, 2000),
    drain(Peer, Left - byte_size(Bytes)).

await_parked(Worker) ->
    await_parked(Worker, erlang:monotonic_time(millisecond) + 3000).

await_parked(Worker, Deadline) ->
    case process_info(Worker, status) of
        {status, waiting} -> ok;
        undefined -> erlang:error(operation_finished_before_overlap);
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

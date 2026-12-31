%% EXPECT: tcp_send_backpressure_ok
%% NERA-622: a send that parks before the peer reads must resume without
%% dropping or duplicating bytes and leave the socket usable.
%% The export goes out in two sends, its records and then its trailer, because
%% which send waits depends on the system. Linux and macOS take only what fits
%% in the socket's buffers, so the records' send waits for the rest. Windows
%% takes a whole send while the socket's send buffer has room, however large,
%% so the records go out at once and the trailer, sent while that buffer is
%% full, is the send that waits.
-module(tcp_send_backpressure).
-export([test/0]).

test() ->
    Opts = [binary, {active, false}, {packet, raw}],
    {ok, Listener} = gen_tcp:listen(0, [{ip, {127,0,0,1}} | Opts]),
    {ok, Port} = inet:port(Listener),
    {ok, Peer} = gen_tcp:connect({127,0,0,1}, Port, Opts),
    {ok, Socket} = gen_tcp:accept(Listener),
    ok = gen_tcp:close(Listener),
    try
        Part1 = binary:copy(<<"field=account&state=enabled\r\n">>, 200000),
        Part2 = binary:copy(<<"field=session&state=expired\r\n">>, 200000),
        Part3 = binary:copy(<<"field=receipt&state=pending\r\n">>, 200000),
        Records = <<Part1/binary, Part2/binary, Part3/binary>>,
        Trailer = <<"end of export\r\n">>,
        Payload = <<Records/binary, Trailer/binary>>,
        Parent = self(),
        {Writer, Ref} = spawn_monitor(fun() ->
            First = gen_tcp:send(Socket, Records),
            Second = gen_tcp:send(Socket, Trailer),
            Parent ! {sent, self(), {First, Second}}
        end),
        ok = await_parked(Writer, erlang:monotonic_time(millisecond) + 3000),
        %% Read only the first record; withhold the rest until the writer is
        %% waiting again with real socket progress.
        Prefix = <<"field=account&state=enabled\r\n">>,
        {ok, Prefix} = gen_tcp:recv(Peer, byte_size(Prefix), 2000),
        ok = await_parked(Writer, erlang:monotonic_time(millisecond) + 3000),
        {ok, Tail} = gen_tcp:recv(Peer, byte_size(Payload) - byte_size(Prefix), 10000),
        Payload = <<Prefix/binary, Tail/binary>>,
        receive
            {sent, Writer, {ok, ok}} -> ok;
            {sent, Writer, Results} -> erlang:error({send_results, Results})
        after 2000 -> erlang:error(send_did_not_finish)
        end,
        receive
            {'DOWN', Ref, process, Writer, normal} -> ok;
            {'DOWN', Ref, process, Writer, Reason} -> erlang:error({writer_exit, Reason})
        after 2000 -> erlang:error(writer_did_not_exit)
        end,
        ok = gen_tcp:send(Socket, <<"next request\r\n">>),
        {ok, <<"next request\r\n">>} = gen_tcp:recv(Peer, 14, 2000)
    after
        gen_tcp:close(Peer),
        gen_tcp:close(Socket)
    end,
    io:format("tcp_send_backpressure_ok~n").

await_parked(Writer, Deadline) ->
    case process_info(Writer, status) of
        {status, waiting} -> ok;
        undefined -> erlang:error(send_finished_before_peer_read);
        _ ->
            case erlang:monotonic_time(millisecond) >= Deadline of
                true -> erlang:error(send_did_not_park);
                false -> await_parked(Writer, Deadline)
            end
    end.

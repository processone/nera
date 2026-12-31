%% EXPECT: tcp_send_backpressure_ok
%% NERA-622: a send that parks before the peer reads must resume without
%% dropping or duplicating bytes and leave the socket usable.
%% The writer streams the export in 1 MB sends, because which send waits
%% depends on the system. Linux and macOS take only what fits in the socket's
%% buffers, so a send waits once they are full. Windows takes a single send
%% whole however large: one 17 MB send of this export, and a short send after
%% it, both finished at once while the peer read nothing, but the third of a
%% run of 1 MB sends waited.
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
        Payload = <<Part1/binary, Part2/binary, Part3/binary, "end of export\r\n">>,
        Parent = self(),
        {Writer, Ref} = spawn_monitor(fun() ->
            Parent ! {sent, self(), [gen_tcp:send(Socket, Block) || Block <- blocks(Payload)]}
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
            {sent, Writer, Results} ->
                [] = [Result || Result <- Results, Result =/= ok]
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

blocks(Bytes) when byte_size(Bytes) =< 1048576 -> [Bytes];
blocks(<<Block:1048576/binary, Rest/binary>>) -> [Block | blocks(Rest)].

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

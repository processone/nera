-module(tcp_recv_close).
-export([test/0]).

%% NERA-538: local stop must wake an already-pending raw receive, not just close its FD.
%% EXPECT: tcp_recv_close_ok

test() ->
    Options = [binary, {active, false}, {packet, raw}],
    {ok, Listener} = gen_tcp:listen(0, [{ip, {127,0,0,1}} | Options]),
    {ok, Port} = inet:port(Listener),
    {ok, Peer} = gen_tcp:connect({127, 0, 0, 1}, Port, Options),
    {ok, Sock} = gen_tcp:accept(Listener),
    Parent = self(),
    Reader = spawn_link(fun () -> Parent ! {received, self(), gen_tcp:recv(Sock, 0)}
            end),
    try
        ok = await_waiting(Reader, erlang:monotonic_time(millisecond) + 2000),
        ok = gen_tcp:close(Sock),
        receive
            {received, Reader, Result} -> {error, closed} = Result
        after
            2000 -> erlang:error(recv_did_not_wake_on_local_close)
        end
    after
        gen_tcp:close(Peer),
        gen_tcp:close(Listener)
    end,
    io:format("tcp_recv_close_ok~n", []),
    ok.

await_waiting(Reader, Deadline) ->
    case process_info(Reader, status) of
        {status, waiting} -> ok;
        _ ->
            case erlang:monotonic_time(millisecond) >= Deadline of
                true -> erlang:error(reader_did_not_wait);
                false ->
                    receive
                    after
                        1 -> await_waiting(Reader, Deadline)
                    end
            end
    end.

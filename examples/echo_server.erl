-module(echo_server).
-export([start/0, accept_loop/1, echo_loop/1]).

start() ->
    {ok, LSock} = gen_tcp:listen(4000, [binary, {active, false}, {packet, raw}]),
    io:format("Listening on port 4000~n", []),
    accept_loop(LSock).

accept_loop(LSock) ->
    {ok, Sock} = gen_tcp:accept(LSock),
    io:format("Client connected~n", []),
    Worker = spawn(fun await_socket/0),
    case gen_tcp:controlling_process(Sock, Worker) of
        ok -> Worker ! {accepted, Sock};
        {error, Reason} ->
            gen_tcp:close(Sock),
            Worker ! abort,
            io:format("Socket handoff failed: ~p~n", [Reason])
    end,
    accept_loop(LSock).

await_socket() ->
    receive
        {accepted, Sock} -> echo_loop(Sock);
        abort -> ok
    end.

echo_loop(Sock) ->
    try echo(Sock)
    after gen_tcp:close(Sock)
    end.

echo(Sock) ->
    case gen_tcp:recv(Sock, 0) of
        {ok, Data} ->
            case gen_tcp:send(Sock, Data) of
                ok -> echo(Sock);
                {error, Reason} -> io:format("Send failed: ~p~n", [Reason])
            end;
        {error, timeout} -> echo(Sock);
        {error, closed} -> io:format("Client disconnected~n", []);
        {error, Reason} -> io:format("Receive failed: ~p~n", [Reason])
    end.

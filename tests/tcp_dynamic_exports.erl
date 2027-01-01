%% EXPECT: tcp_dynamic_exports_ok
%% NERA-887: native TCP functions must appear in function_exported/3 as on BEAM.
%% Those once missing from apply/3 must also work as external funs, through a
%% non-tail apply/3 call, and as the function a spawned process starts with.
-module(tcp_dynamic_exports).
-export([test/0]).

test() ->
    ok = exchange(applied(fun call/3)),
    ok = exchange(applied(fun call_then_return/3)),
    ok =
        exchange({
                fun gen_tcp:listen/2,
                fun inet:port/1,
                fun gen_tcp:connect/3,
                fun gen_tcp:accept/1,
                fun gen_tcp:send/2,
                fun gen_tcp:recv/2,
                fun gen_tcp:unrecv/2,
                fun gen_tcp:shutdown/2,
                fun close_all/1
            }),
    ok = spawned(),
    lists:foreach(fun ({Module, Function, Arity}) ->
            case erlang:function_exported(Module, Function, Arity) of
                true -> ok;
                false -> erlang:error({missing_export, Module, Function, Arity})
            end
        end, [
            {gen_tcp, listen, 2},
            {inet, port, 1},
            {gen_tcp, connect, 3},
            {gen_tcp, accept, 1},
            {gen_tcp, send, 2},
            {gen_tcp, recv, 2},
            {gen_tcp, recv, 3},
            {gen_tcp, controlling_process, 2},
            {gen_tcp, unrecv, 2},
            {gen_tcp, shutdown, 2},
            {gen_tcp, close, 1},
            {inet, setopts, 2}
        ]),
    false = erlang:function_exported(gen_tcp, close, 2),
    false = erlang:function_exported(inet, port, 2),
    io:format("tcp_dynamic_exports_ok~n").

applied(Call) -> {fun (P, O) -> Call(gen_tcp, listen, [P, O])
        end, fun (S) -> Call(inet, port, [S])
        end, fun (A, P, O) -> Call(gen_tcp, connect, [A, P, O])
        end, fun (S) -> Call(gen_tcp, accept, [S])
        end, fun (S, D) -> Call(gen_tcp, send, [S, D])
        end, fun (S, N) -> Call(gen_tcp, recv, [S, N])
        end, fun (S, D) -> Call(gen_tcp, unrecv, [S, D])
        end, fun (S, H) -> Call(gen_tcp, shutdown, [S, H])
        end, fun (Sockets) -> lists:foreach(fun (S) -> ok = Call(gen_tcp, close, [S])
            end, Sockets)
        end}.

call(Module, Function, Args) -> erlang:apply(Module, Function, Args).

%% The result is matched after apply/3 returns, so Nera compiles this as a
%% non-tail call: the caller must resume with the value of a native call that
%% waited on I/O.
call_then_return(Module, Function, Args) ->
    {result, Result} = {result, erlang:apply(Module, Function, Args)},
    Result.

close_all(Sockets) -> lists:foreach(fun gen_tcp:close/1, Sockets).

exchange({Listen, GetPort, Connect, Accept, Send, Recv, Unrecv, Shutdown, CloseAll}) ->
    Ip = {127, 0, 0, 1},
    Opts = [binary, {active, false}, {exit_on_close, false}],
    {ok, Listener} = Listen(0, [{ip, Ip} | Opts]),
    {ok, Port} = GetPort(Listener),
    {ok, Client1} = Connect(Ip, Port, Opts),
    {ok, Peer1} = Accept(Listener),
    {ok, Client2} = Connect(Ip, Port, Opts),
    {ok, Peer2} = Accept(Listener),
    ok = Send(Client1, <<"/status\r\n">>),
    ok = Unrecv(Peer1, <<"GET ">>),
    {ok, <<"GET /status\r\n">>} = Recv(Peer1, 13),
    ok = Shutdown(Peer1, write),
    {error, closed} = Recv(Client1, 0),
    ok = CloseAll([Client1, Client2]),
    {error, closed} = gen_tcp:recv(Peer1, 0, 2000),
    {error, closed} = gen_tcp:recv(Peer2, 0, 2000),
    ok = gen_tcp:close(Peer1),
    ok = gen_tcp:close(Peer2),
    ok = gen_tcp:close(Listener).

%% The acceptor child waits on I/O until the client connects; it must then
%% exit normally rather than rerun accept/1. The socket it accepted closes
%% with it, which the client sees. The sender child's data must reach the
%% client.
spawned() ->
    Ip = {127, 0, 0, 1},
    Opts = [binary, {active, false}],
    {ok, Listener} = gen_tcp:listen(0, [{ip, Ip} | Opts]),
    {ok, Port} = inet:port(Listener),
    {Acceptor, AcceptorRef} = spawn_monitor(gen_tcp, accept, [Listener]),
    %% Connect only once the accept waits, so the child is woken with its value.
    ok = await_waiting(Acceptor, erlang:monotonic_time(millisecond) + 5000),
    {ok, Client1} = gen_tcp:connect(Ip, Port, Opts),
    normal = down(Acceptor, AcceptorRef),
    {error, closed} = gen_tcp:recv(Client1, 0, 5000),
    {ok, Client2} = gen_tcp:connect(Ip, Port, Opts),
    {ok, Peer} = gen_tcp:accept(Listener, 5000),
    {Sender, SenderRef} = spawn_monitor(gen_tcp, send, [Peer, <<"hello from a child">>]),
    normal = down(Sender, SenderRef),
    {ok, <<"hello from a child">>} = gen_tcp:recv(Client2, 18, 5000),
    ok = gen_tcp:close(Client1),
    ok = gen_tcp:close(Client2),
    ok = gen_tcp:close(Peer),
    ok = gen_tcp:close(Listener).

down(Pid, Ref) ->
    receive
        {'DOWN', Ref, process, Pid, Reason} -> Reason
    after
        5000 -> error({no_down, Pid})
    end.

await_waiting(Pid, Deadline) ->
    case process_info(Pid, status) of
        {status, waiting} -> ok;
        _ ->
            case erlang:monotonic_time(millisecond) >= Deadline of
                true -> error({accept_not_waiting, Pid});
                false ->
                    receive
                    after
                        1 -> await_waiting(Pid, Deadline)
                    end
            end
    end.

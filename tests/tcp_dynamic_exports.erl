%% EXPECT: tcp_dynamic_exports_ok
%% NERA-887: native TCP functions must appear in function_exported/3 as on BEAM.
%% Those once missing from apply/3 must also work as external funs.
-module(tcp_dynamic_exports).
-export([test/0]).

test() ->
    ok = exchange({fun (P, O) -> call(gen_tcp, listen, [P, O])
                end, fun (S) -> call(inet, port, [S])
                end, fun (A, P, O) -> call(gen_tcp, connect, [A, P, O])
                end, fun (S) -> call(gen_tcp, accept, [S])
                end, fun (S, D) -> call(gen_tcp, send, [S, D])
                end, fun (S, N) -> call(gen_tcp, recv, [S, N])
                end, fun (S, D) -> call(gen_tcp, unrecv, [S, D])
                end, fun (S, H) -> call(gen_tcp, shutdown, [S, H])
                end, fun (Sockets) -> lists:foreach(fun (S) -> ok = call(gen_tcp, close, [S])
                    end, Sockets)
                end}),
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

call(Module, Function, Args) -> erlang:apply(Module, Function, Args).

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

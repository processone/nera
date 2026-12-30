-module(tcp_idle_passive).
-export([test/0]).

%% EXPECT: tcp_idle_passive_ok
%% A passive echo server, one acceptor and one receiver per connection, each
%% waiting in gen_tcp:accept/1 or gen_tcp:recv/2 with no timeout. Connections
%% that went quiet must not use up what serves the others: once every idle
%% client has been echoed, a new client is still accepted and echoed, and so
%% is each idle one again. Windows once held a worker of a pool of at most
%% four for every waiting accept and receive, so the server stopped answering
%% at its fourth client.
test() ->
    Self = self(),
    {Pid, Ref} = spawn_monitor(fun () -> Self ! {served, scenario(Self)} end),
    receive
        {served, _Idle} ->
            receive {'DOWN', Ref, process, Pid, _} -> ok end,
            io:format("tcp_idle_passive_ok~n");
        {'DOWN', Ref, process, Pid, Reason} ->
            erlang:error({scenario_failed, Reason})
    after 25000 ->
        erlang:error({stalled_after, progress(0)})
    end,
    halt(0).

scenario(Parent) ->
    {ok, Listener} = gen_tcp:listen(0, [{ip, {127,0,0,1}}, binary, {active, false}]),
    {ok, Port} = inet:port(Listener),
    spawn_link(fun () -> acceptor(Listener) end),
    Idle = [connect_and_echo(Port, N, Parent) || N <- lists:seq(1, idle_count())],
    {_, Late} = connect_and_echo(Port, idle_count() + 1, Parent),
    ok = gen_tcp:close(Late),
    lists:foreach(fun ({N, Socket}) -> ok = echo(Socket, N) end, Idle),
    length(Idle).

%% Each idle connection holds two descriptors in this one program. Unix test
%% hosts start with soft limits of 256 (macOS) or 1024 descriptors; Windows has
%% no such limit, and its count is the one this fixture was written for.
idle_count() ->
    case os:type() of
        {win32, _} -> 1000;
        _ -> 100
    end.

%% The acceptor and the receivers end quietly when the scenario's sockets
%% close; a failure while it runs shows as a missing echo on the client side.
acceptor(Listener) ->
    case gen_tcp:accept(Listener) of
        {ok, Socket} ->
            Receiver = spawn(fun () -> receive {socket, S} -> echo_loop(S) end end),
            ok = gen_tcp:controlling_process(Socket, Receiver),
            Receiver ! {socket, Socket},
            acceptor(Listener);
        {error, _} ->
            ok
    end.

echo_loop(Socket) ->
    case gen_tcp:recv(Socket, 0) of
        {ok, Data} ->
            ok = gen_tcp:send(Socket, Data),
            echo_loop(Socket);
        {error, _} ->
            ok
    end.

connect_and_echo(Port, N, Parent) ->
    {ok, Socket} = gen_tcp:connect({127,0,0,1}, Port, [binary, {active, false}]),
    ok = echo(Socket, N),
    Parent ! {progress, N},
    {N, Socket}.

echo(Socket, N) ->
    ok = gen_tcp:send(Socket, <<N:32>>),
    case gen_tcp:recv(Socket, 4, 5000) of
        {ok, <<N:32>>} -> ok;
        Other -> erlang:error({no_echo, N, Other})
    end.

%% The last client the server echoed before the scenario stopped; the clients
%% after the idle ones are numbered on from them.
progress(Last) ->
    receive {progress, N} -> progress(N) after 0 -> Last end.

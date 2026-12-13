-module(echo_server).
-export([start/0, start/1, stop/1]).

-define(DRAIN_MS, 200).
-define(WARM_READ_MS, 10).

start() -> start(none).

start(Observer) ->
    process_flag(trap_exit, true),
    {ok, Listener} =
        gen_tcp:listen(4000, [binary, {active, false}, {packet, raw}, {reuseaddr, true}]),
    Server = self(),
    Acceptor = spawn_link(fun () -> accept(Listener, Server)
            end),
    io:format("Listening on port 4000~n", []),
    notify(Observer, {started, Acceptor}),
    serve(Listener, Acceptor, #{}, Observer).

stop(Server) ->
    Server ! stop,
    ok.

accept(Listener, Server) ->
    case gen_tcp:accept(Listener) of
        {ok, Sock} ->
            Server ! {accepted, self(), Sock},
            receive
                {handoff, Worker} ->
                    handoff(Sock, Server, Worker),
                    accept(Listener, Server);
                stop -> gen_tcp:close(Sock)
            end;
        {error, closed} -> ok;
        {error, Reason} -> exit({accept_failed, Reason})
    end.

serve(Listener, Acceptor, Workers, Observer) ->
    receive
        {accepted, Acceptor, Sock} ->
            io:format("Client connected~n", []),
            Server = self(),
            Worker = spawn_link(fun () -> await_socket(Server)
                    end),
            notify(Observer, {worker, Worker}),
            Acceptor ! {handoff, Worker},
            serve(Listener, Acceptor, Workers#{Worker => {Sock, reading}}, Observer);
        {send_echo, Worker, Bytes} ->
            #{Worker := {Sock, _}} = Workers,
            notify(Observer, {sending, Worker, Bytes}),
            Worker ! send_echo,
            serve(Listener, Acceptor, Workers#{Worker := {Sock, sending}}, Observer);
        {read_next, Worker} ->
            #{Worker := {Sock, sending}} = Workers,
            notify(Observer, {reading, Worker}),
            Worker ! read_next,
            serve(Listener, Acceptor, Workers#{Worker := {Sock, reading_warm}}, Observer);
        {'EXIT', Acceptor, Reason} -> exit({acceptor_stopped, Reason});
        {'EXIT', Worker, Reason} when is_map_key(Worker, Workers) ->
            serve(Listener, Acceptor, worker_exited(Worker, Reason, Workers), Observer);
        stop ->
            Started = erlang:monotonic_time(millisecond),
            Deadline = Started + ?DRAIN_MS,
            ok = gen_tcp:close(Listener),
            Acceptor ! stop,
            notify(Observer, {stopping, Started}),
            maps:foreach(fun (Worker, {Sock, reading}) -> cancel(Worker, Sock);
            (Worker, {_, reading_warm}) -> Worker ! {finish, Deadline};
            (_, {_, sending}) -> ok
            end, Workers),
            Result = drain(Acceptor, Workers, Deadline, drained),
            notify(Observer, {stopped, Result});
        {'EXIT', Pid, Reason} when is_pid(Pid), Reason =/= normal -> exit(Reason);
        {'EXIT', _, _} -> serve(Listener, Acceptor, Workers, Observer)
    end.

%% Keep ownership outside the worker so the server can abort inet output even
%% after the writer dies. Only that worker performs application I/O on the socket.
handoff(Sock, Server, Worker) ->
    case gen_tcp:controlling_process(Sock, Server) of
        ok -> Worker ! {accepted, Sock};
        {error, Reason} ->
            gen_tcp:close(Sock),
            Worker ! stop,
            io:format("Socket handoff failed: ~p~n", [Reason])
    end.

cancel(Worker, Sock) ->
    gen_tcp:close(Sock),
    Worker ! stop,
    ok.

%% A socket stays open only for output the server admitted before stop.
drain(none, Workers, _Deadline, Result) when map_size(Workers) =:= 0 -> Result;
drain(Acceptor, Workers, Deadline, Result) ->
    case Deadline - erlang:monotonic_time(millisecond) of
        Left when Left > 0 ->
            receive
                {accepted, Acceptor, _} -> drain(Acceptor, Workers, Deadline, Result);
                {send_echo, _, _} -> drain(Acceptor, Workers, Deadline, Result);
                {read_next, Worker} ->
                    Worker ! {finish, Deadline},
                    drain(Acceptor, Workers, Deadline, Result);
                {'EXIT', Acceptor, _} -> drain(none, Workers, Deadline, Result);
                {'EXIT', Worker, Reason} when is_map_key(Worker, Workers) ->
                    #{Worker := {_, Phase}} = Workers,
                    Next = case Reason =/= normal andalso Phase =/= reading of
                            true -> interrupted;
                            false -> Result
                        end,
                    drain(Acceptor, worker_exited(Worker, Reason, Workers), Deadline, Next)
            after
                Left -> expire(Workers)
            end;
        _ -> expire(Workers)
    end.

expire(Workers) ->
    maps:foreach(fun (Worker, {Sock, _}) ->
        abort_socket(Sock),
        exit(Worker, kill)
    end, Workers),
    {deadline, erlang:monotonic_time(millisecond)}.

worker_exited(Worker, Reason, Workers) ->
    case Workers of
        #{Worker := {Sock, _}} when Reason =/= normal -> abort_socket(Sock);
        _ -> ok
    end,
    maps:remove(Worker, Workers).

%% Closing a busy inet port can wait behind its output; native close does not flush.
abort_socket(Sock) when is_integer(Sock) -> gen_tcp:close(Sock);
abort_socket(Sock) -> exit(Sock, kill).

await_socket(Server) ->
    receive
        {accepted, Sock} ->
            try
                echo(Sock, Server, infinity)
            after
                gen_tcp:close(Sock)
            end;
        stop -> ok
    end.

%% A send may only have queued bytes. Poll warm reads so stop can redirect
%% them to the drain without closing a socket that still holds output.
echo(Sock, Server, Timeout) ->
    receive
        {finish, Deadline} -> finish(Sock, Deadline);
        stop -> ok
    after
        0 ->
            case gen_tcp:recv(Sock, 0, Timeout) of
                {ok, Data} ->
                    Server ! {send_echo, self(), byte_size(Data)},
                    receive
                        send_echo -> send_echo(Sock, Data, Server);
                        {finish, Deadline} -> finish(Sock, Deadline);
                        stop -> ok
                    end;
                {error, timeout} -> echo(Sock, Server, Timeout);
                {error, closed} -> io:format("Client disconnected~n", []);
                {error, Reason} ->
                    io:format("Receive failed: ~p~n", [Reason]),
                    exit({echo_receive_failed, Reason})
            end
    end.

send_echo(Sock, Data, Server) ->
    case gen_tcp:send(Sock, Data) of
        ok ->
            Server ! {read_next, self()},
            receive
                read_next -> echo(Sock, Server, ?WARM_READ_MS);
                {finish, Deadline} -> finish(Sock, Deadline)
            end;
        {error, Reason} ->
            io:format("Send failed: ~p~n", [Reason]),
            exit({echo_send_failed, Reason})
    end.

%% A clean peer FIN lets us close without resetting queued output. The
%% coordinator alone aborts the socket if the peer stalls or keeps writing.
finish(Sock, Deadline) ->
    case Deadline - erlang:monotonic_time(millisecond) of
        Left when Left > 0 ->
            case gen_tcp:recv(Sock, 0, Left) of
                {ok, _} -> finish(Sock, Deadline);
                {error, closed} -> ok;
                {error, timeout} -> await_cutoff();
                {error, Reason} -> exit({echo_drain_failed, Reason})
            end;
        _ -> await_cutoff()
    end.

await_cutoff() ->
    receive
    after
        infinity -> ok
    end.

notify(none, _) -> ok;
notify(Observer, Event) ->
    Observer ! {echo, self(), Event},
    ok.

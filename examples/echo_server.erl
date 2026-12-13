-module(echo_server).
-export([start/0, start/1, stop/1]).

-define(DRAIN_MS, 200).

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
            Server = self(),
            Worker = spawn_link(fun () -> await_socket(Server)
                    end),
            notify(Observer, {worker, Worker}),
            Acceptor ! {handoff, Worker},
            serve(Listener, Acceptor, Workers#{Worker => {Sock, reading}}, Observer);
        {send_echo, Worker, Bytes} ->
            #{Worker := {Sock, reading}} = Workers,
            notify(Observer, {sending, Worker, Bytes}),
            Worker ! send_echo,
            serve(Listener, Acceptor, Workers#{Worker := {Sock, sending}}, Observer);
        {read_next, Worker} ->
            #{Worker := {Sock, sending}} = Workers,
            notify(Observer, {reading, Worker}),
            Worker ! read_next,
            serve(Listener, Acceptor, Workers#{Worker := {Sock, reading}}, Observer);
        {'EXIT', Acceptor, Reason} -> exit({acceptor_stopped, Reason});
        {'EXIT', Worker, Reason} when is_map_key(Worker, Workers) ->
            serve(Listener, Acceptor, worker_exited(Worker, Reason, Workers), Observer);
        stop ->
            Deadline = erlang:monotonic_time(millisecond) + ?DRAIN_MS,
            ok = gen_tcp:close(Listener),
            Acceptor ! stop,
            notify(Observer, stopping),
            maps:foreach(fun (Worker, {Sock, reading}) -> cancel(Worker, Sock);
            (_, {_, sending}) -> ok
            end, Workers),
            Result = drain(Acceptor, Workers, Deadline),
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
drain(none, Workers, _Deadline) when map_size(Workers) =:= 0 -> drained;
drain(Acceptor, Workers, Deadline) ->
    case Deadline - erlang:monotonic_time(millisecond) of
        Left when Left > 0 ->
            receive
                {accepted, Acceptor, _} -> drain(Acceptor, Workers, Deadline);
                {send_echo, _, _} -> drain(Acceptor, Workers, Deadline);
                {read_next, Worker} ->
                    Worker ! {finish, Deadline},
                    drain(Acceptor, Workers, Deadline);
                {'EXIT', Acceptor, _} -> drain(none, Workers, Deadline);
                {'EXIT', Worker, Reason} when is_map_key(Worker, Workers) ->
                    drain(Acceptor, worker_exited(Worker, Reason, Workers), Deadline)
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
    deadline.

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
                echo(Sock, Server)
            after
                gen_tcp:close(Sock)
            end;
        stop -> ok
    end.

echo(Sock, Server) ->
    case gen_tcp:recv(Sock, 0) of
        {ok, Data} ->
            Server ! {send_echo, self(), byte_size(Data)},
            receive
                send_echo -> send_echo(Sock, Data, Server);
                stop -> ok
            end;
        {error, timeout} -> echo(Sock, Server);
        {error, closed} -> ok;
        {error, Reason} -> io:format("Receive failed: ~p~n", [Reason])
    end.

send_echo(Sock, Data, Server) ->
    case gen_tcp:send(Sock, Data) of
        ok ->
            Server ! {read_next, self()},
            receive
                read_next -> echo(Sock, Server);
                {finish, Deadline} -> finish(Sock, Deadline, 0);
                stop -> ok
            end;
        {error, Reason} -> io:format("Send failed: ~p~n", [Reason])
    end.

%% Closing with unread TCP input can reset the stream and discard queued output.
%% Never echo this input or give its peer more than the original drain budget.
finish(Sock, Deadline, Timeout) ->
    case gen_tcp:recv(Sock, 0, Timeout) of
        {ok, _} ->
            case Deadline - erlang:monotonic_time(millisecond) of
                Left when Left > 0 -> finish(Sock, Deadline, Left);
                _ -> ok
            end;
        {error, _} -> ok
    end.

notify(none, _) -> ok;
notify(Observer, Event) ->
    Observer ! {echo, self(), Event},
    ok.

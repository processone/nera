-module(echo_server).
-export([start/0, start/1, stop/1]).

-define(DRAIN_MS, 200).
-define(QUIET_MS, 50).

start() -> start(none).

start(Observer) ->
    process_flag(trap_exit, true),
    Listener =
        case gen_tcp:listen(4000, [
            binary,
            {active, false},
            {packet, raw},
            {reuseaddr, true},
            {show_econnreset, true}
        ]) of
            {ok, Sock} -> Sock;
            {error, Reason} -> exit({listen_failed, Reason})
        end,
    Server = self(),
    Owner = spawn(fun () -> own_connections(Server)
            end),
    Acceptor = spawn_link(fun () -> accept(Listener, Server, Owner)
            end),
    io:format("Listening on port 4000~n", []),
    notify(Observer, {started, Acceptor}),
    serve(Listener, Acceptor, Owner, #{}, Observer).

stop(Server) ->
    Server ! stop,
    ok.

%% An independent owner can abort busy inet ports even if the server is killed.
own_connections(Server) ->
    process_flag(trap_exit, true),
    Ref = monitor(process, Server),
    own_connections(Server, Ref, #{}).

own_connections(Server, Ref, Sockets) ->
    receive
        {owned, Sock, Worker} ->
            Worker ! {accepted, Sock},
            own_connections(Server, Ref, Sockets#{Sock => true});
        {forget, Sock} -> own_connections(Server, Ref, maps:remove(Sock, Sockets));
        {'EXIT', Sock, _} -> own_connections(Server, Ref, maps:remove(Sock, Sockets));
        {'DOWN', Ref, process, Server, normal} -> ok;
        {'DOWN', Ref, process, Server, _} -> maps:foreach(fun (Sock, _) -> abort_socket(Sock)
            end, Sockets)
    end.

accept(Listener, Server, Owner) ->
    case gen_tcp:accept(Listener) of
        {ok, Sock} ->
            Server ! {accepted, self(), Sock},
            receive
                {handoff, Worker} ->
                    handoff(Sock, Owner, Worker),
                    accept(Listener, Server, Owner);
                stop -> gen_tcp:close(Sock)
            end;
        {error, closed} -> ok;
        {error, Reason} -> exit({accept_failed, Reason})
    end.

handoff(Sock, Owner, Worker) ->
    case gen_tcp:controlling_process(Sock, Owner) of
        ok -> Owner ! {owned, Sock, Worker};
        {error, Reason} ->
            gen_tcp:close(Sock),
            Worker ! stop,
            io:format("Socket handoff failed: ~p~n", [Reason])
    end.

serve(Listener, Acceptor, Owner, Workers, Observer) ->
    receive
        {accepted, Acceptor, Sock} ->
            io:format("Client connected~n", []),
            Server = self(),
            Worker = spawn_link(fun () -> await_socket(Server)
                    end),
            notify(Observer, {worker, Worker, Sock}),
            Acceptor ! {handoff, Worker},
            serve(Listener, Acceptor, Owner, Workers#{Worker => {Sock, reading}}, Observer);
        {send_echo, Worker, Bytes} ->
            #{Worker := {Sock, _}} = Workers,
            notify(Observer, {sending, Worker, Bytes}),
            Worker ! send_echo,
            serve(Listener, Acceptor, Owner, Workers#{Worker := {Sock, sending}}, Observer);
        {read_next, Worker} ->
            #{Worker := {Sock, sending}} = Workers,
            notify(Observer, {reading, Worker}),
            Worker ! read_next,
            serve(Listener, Acceptor, Owner, Workers#{Worker := {Sock, reading_warm}}, Observer);
        {'EXIT', Acceptor, Reason} -> exit({acceptor_stopped, Reason});
        {'EXIT', Worker, Reason} when is_map_key(Worker, Workers) ->
            serve(Listener, Acceptor, Owner, worker_exited(Worker, Reason, Owner, Workers), Observer);
        stop ->
            Started = erlang:monotonic_time(millisecond),
            Deadline = Started + ?DRAIN_MS,
            ok = gen_tcp:close(Listener),
            Acceptor ! stop,
            notify(Observer, {stopping, Started}),
            Stopping = maps:map(fun (Worker, {Sock, reading}) ->
                    gen_tcp:close(Sock),
                    Worker ! stop,
                    {Sock, reading};
                (Worker, {Sock, reading_warm}) ->
                    erlang:send_after(?QUIET_MS, self(), {close_quiet, Worker}),
                    {Sock, reading_warm};
                (_, Sending) -> Sending
                end, Workers),
            Result = drain(Acceptor, Owner, Stopping, Deadline, drained),
            notify(Observer, {stopped, Result});
        {'EXIT', Pid, Reason} when is_pid(Pid), Reason =/= normal -> exit(Reason);
        {'EXIT', _, _} -> serve(Listener, Acceptor, Owner, Workers, Observer)
    end.

%% A parked warm read can discard late input before the one-shot stop timer closes it.
drain(none, _Owner, Workers, _Deadline, Result) when map_size(Workers) =:= 0 -> Result;
drain(Acceptor, Owner, Workers, Deadline, Result) ->
    case Deadline - erlang:monotonic_time(millisecond) of
        Left when Left > 0 ->
            receive
                {accepted, Acceptor, _} -> drain(Acceptor, Owner, Workers, Deadline, Result);
                {send_echo, Worker, _} ->
                    case Workers of
                        #{Worker := {Sock, reading_warm}} ->
                            Worker ! {finish, Deadline},
                            drain(Acceptor, Owner, Workers#{Worker := {Sock, finishing}}, Deadline,
                                Result);
                        _ -> drain(Acceptor, Owner, Workers, Deadline, Result)
                    end;
                {close_quiet, Worker} ->
                    case Workers of
                        #{Worker := {Sock, reading_warm}} ->
                            %% inet close can wait for driver output; the server must keep the deadline.
                            Closer = spawn_link(fun () ->
                                        gen_tcp:close(Sock),
                                        Worker ! stop
                                    end),
                            Closing =
                                Workers#{
                                    Worker := {Sock, closing_read},
                                    Closer => {Sock, closing_socket}
                                },
                            drain(Acceptor, Owner, Closing, Deadline, Result);
                        _ -> drain(Acceptor, Owner, Workers, Deadline, Result)
                    end;
                {read_next, Worker} ->
                    Worker ! {finish, Deadline},
                    drain(Acceptor, Owner, Workers, Deadline, Result);
                {'EXIT', Acceptor, _} -> drain(none, Owner, Workers, Deadline, Result);
                {'EXIT', Worker, Reason} when is_map_key(Worker, Workers) ->
                    #{Worker := {_, Phase}} = Workers,
                    Next = case Reason =/= normal andalso Phase =/= reading of
                            true -> interrupted(Reason, Result);
                            false -> Result
                        end,
                    Remaining = worker_exited(Worker, Reason, Owner, Workers),
                    drain(Acceptor, Owner, Remaining, Deadline, Next)
            after
                Left -> expire(Workers)
            end;
        _ -> expire(Workers)
    end.

interrupted({echo_send_failed, econnreset}, _) -> peer_reset;
interrupted({echo_receive_failed, econnreset}, _) -> peer_reset;
interrupted({echo_drain_failed, econnreset}, _) -> peer_reset;
interrupted(_, peer_reset) -> peer_reset;
interrupted(_, _) -> interrupted.

expire(Workers) ->
    maps:foreach(fun (Worker, {Sock, _}) ->
        abort_socket(Sock),
        exit(Worker, kill)
    end, Workers),
    {deadline, erlang:monotonic_time(millisecond)}.

worker_exited(Worker, Reason, Owner, Workers) ->
    #{Worker := {Sock, Phase}} = Workers,
    case Reason of
        normal -> ok;
        _ -> abort_socket(Sock)
    end,
    case Phase of
        closing_read -> ok;
        _ -> Owner ! {forget, Sock}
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
                {finish, Deadline} -> finish(Sock, Deadline);
                stop -> ok
            end;
        {error, closed} -> io:format("Client disconnected~n", []);
        {error, Reason} ->
            io:format("Receive failed: ~p~n", [Reason]),
            exit({echo_receive_failed, Reason})
    end.

send_echo(Sock, Data, Server) ->
    case gen_tcp:send(Sock, Data) of
        ok ->
            Server ! {read_next, self()},
            receive
                read_next -> echo(Sock, Server);
                {finish, Deadline} -> finish(Sock, Deadline)
            end;
        {error, Reason} ->
            io:format("Send failed: ~p~n", [Reason]),
            exit({echo_send_failed, Reason})
    end.

%% Discard queued input to avoid a reset on close, but don't wait for peer FIN
%% once input is quiet. Only the server can force the socket closed at cutoff.
finish(Sock, Deadline) ->
    case Deadline - erlang:monotonic_time(millisecond) of
        Left when Left > 0 ->
            case gen_tcp:recv(Sock, 0, min(Left, ?QUIET_MS)) of
                {ok, _} -> finish(Sock, Deadline);
                {error, closed} -> ok;
                {error, timeout} when Left > ?QUIET_MS -> ok;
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

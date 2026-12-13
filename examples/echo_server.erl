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
    Owner = spawn_link(fun () -> own_connections(Server)
            end),
    Acceptor = spawn_link(fun () ->
                try
                    accept(Listener, Owner)
                after
                    Owner ! accepts_done
                end
            end),
    io:format("Listening on port 4000~n", []),
    notify(Observer, {started, Acceptor, Owner}),
    serve(Listener, Acceptor, Owner, #{}, Observer).

stop(Server) ->
    Server ! stop,
    ok.

%% The owner never waits for a graceful close, so its cutoff is independent of the server.
own_connections(Server) ->
    process_flag(trap_exit, true),
    Ref = monitor(process, Server),
    own(Server, Ref, #{}, infinity, false, drained).

own(Server, Ref, Sockets, infinity, AcceptsDone, Result) ->
    receive
        {stop, Deadline} -> own(Server, Ref, Sockets, Deadline, AcceptsDone, Result)
    after
        0 -> owner_next(Server, Ref, Sockets, infinity, AcceptsDone, Result)
    end;
own(Server, Ref, Sockets, Deadline, AcceptsDone, Result) ->
    owner_next(Server, Ref, Sockets, Deadline, AcceptsDone, Result).

owner_next(Server, Ref, Sockets, Deadline, AcceptsDone, Result) ->
    case remaining(Deadline) of
        0 -> socket_cutoff(Server, Sockets);
        _ when Deadline =/= infinity, AcceptsDone, map_size(Sockets) =:= 0 ->
            Server ! {sockets_done, Result};
        Left ->
            receive
                Work ->
                    case remaining(Deadline) of
                        0 -> socket_cutoff(Server, Sockets);
                        _ -> owner_work(Work, Server, Ref, Sockets, Deadline, AcceptsDone, Result)
                    end
            after
                Left -> socket_cutoff(Server, Sockets)
            end
    end.

remaining(infinity) -> infinity;
remaining(Deadline) -> max(0, Deadline - erlang:monotonic_time(millisecond)).

socket_cutoff(Server, Sockets) ->
    abort_all(Sockets),
    Server ! {sockets_done, {deadline, erlang:monotonic_time(millisecond)}}.

owner_work(Work, Server, Ref, Sockets, Deadline, AcceptsDone, Result) ->
    case Work of
        {owned, Acceptor, Sock} when Deadline =:= infinity ->
            Server ! {accepted, Acceptor, Sock},
            own(Server, Ref, Sockets#{Sock => open}, Deadline, AcceptsDone, Result);
        {owned, _, Sock} ->
            abort_socket(Sock),
            own(Server, Ref, Sockets, Deadline, AcceptsDone, Result);
        {close, Sock} ->
            Closing = case Sockets of
                    #{Sock := open} ->
                        Owner = self(),
                        Closer = spawn(fun () -> Owner ! {closed, Sock, catch gen_tcp:close(Sock)}
                                end),
                        Sockets#{Sock := Closer};
                    _ -> Sockets
                end,
            own(Server, Ref, Closing, Deadline, AcceptsDone, Result);
        {closed, Sock, ok} ->
            own(Server, Ref, maps:remove(Sock, Sockets), Deadline, AcceptsDone, Result);
        {closed, Sock, _} ->
            Next = case Deadline =/= infinity andalso is_map_key(Sock, Sockets) of
                    true -> interrupted;
                    false -> Result
                end,
            own(Server, Ref, abort(Sock, Sockets), Deadline, AcceptsDone, Next);
        {abort, Sock} -> own(Server, Ref, abort(Sock, Sockets), Deadline, AcceptsDone, Result);
        {stop, Expires} -> own(Server, Ref, Sockets, Expires, AcceptsDone, Result);
        accepts_done -> own(Server, Ref, Sockets, Deadline, true, Result);
        {'DOWN', Ref, process, Server, _} -> abort_all(Sockets);
        {'EXIT', _, _} -> own(Server, Ref, Sockets, Deadline, AcceptsDone, Result)
    end.

abort(Sock, Sockets) ->
    case Sockets of
        #{Sock := Closer} -> abort_connection(Sock, Closer);
        _ -> ok
    end,
    maps:remove(Sock, Sockets).

abort_all(Sockets) -> maps:foreach(fun abort_connection/2, Sockets).

abort_connection(Sock, Closer) ->
    abort_socket(Sock),
    case Closer of
        open -> ok;
        _ -> exit(Closer, kill)
    end.

accept(Listener, Owner) ->
    case gen_tcp:accept(Listener) of
        {ok, Sock} ->
            case gen_tcp:controlling_process(Sock, Owner) of
                ok ->
                    Owner ! {owned, self(), Sock},
                    receive
                        {admitted, Sock} -> accept(Listener, Owner);
                        stop -> ok
                    end;
                {error, Reason} ->
                    gen_tcp:close(Sock),
                    io:format("Socket handoff failed: ~p~n", [Reason]),
                    accept(Listener, Owner)
            end;
        {error, closed} -> ok;
        {error, Reason} -> exit({accept_failed, Reason})
    end.

serve(Listener, Acceptor, Owner, Workers, Observer) ->
    receive
        {accepted, Acceptor, Sock} ->
            io:format("Client connected~n", []),
            Server = self(),
            Worker = spawn_link(fun () -> echo(Sock, Server)
                    end),
            notify(Observer, {worker, Worker, Sock}),
            Acceptor ! {admitted, Sock},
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
            Owner ! {stop, Deadline},
            ok = gen_tcp:close(Listener),
            Acceptor ! stop,
            notify(Observer, {stopping, Started}),
            maps:foreach(fun (Worker, {Sock, reading}) -> close(Owner, Worker, Sock);
            (Worker, {_, reading_warm}) ->
                erlang:send_after(?QUIET_MS, self(), {close_quiet, Worker});
            (_, _) -> ok
            end, Workers),
            Result = drain(Owner, Workers, Deadline, drained, waiting),
            notify(Observer, {stopped, Result});
        {'EXIT', Pid, Reason} when is_pid(Pid), Reason =/= normal -> exit(Reason);
        {'EXIT', _, _} -> serve(Listener, Acceptor, Owner, Workers, Observer)
    end.

close(Owner, Worker, Sock) ->
    Worker ! stop,
    Owner ! {close, Sock}.

drain(_Owner, Workers, _Deadline, Result, done) when map_size(Workers) =:= 0 -> Result;
drain(Owner, Workers, Deadline, Result, Sockets) ->
    receive
        {accepted, _, Sock} ->
            Owner ! {close, Sock},
            drain(Owner, Workers, Deadline, Result, Sockets);
        {send_echo, Worker, _} ->
            case Workers of
                #{Worker := {Sock, reading_warm}} ->
                    Worker ! {finish, Deadline},
                    drain(Owner, Workers#{Worker := {Sock, finishing}}, Deadline, Result, Sockets);
                _ -> drain(Owner, Workers, Deadline, Result, Sockets)
            end;
        {close_quiet, Worker} ->
            case Workers of
                #{Worker := {Sock, reading_warm}} ->
                    close(Owner, Worker, Sock),
                    drain(Owner, Workers#{Worker := {Sock, finishing}}, Deadline, Result, Sockets);
                _ -> drain(Owner, Workers, Deadline, Result, Sockets)
            end;
        {read_next, Worker} ->
            Worker ! {finish, Deadline},
            drain(Owner, Workers, Deadline, Result, Sockets);
        {'EXIT', Worker, Reason} when is_map_key(Worker, Workers) ->
            #{Worker := {_, Phase}} = Workers,
            Next = case Reason =/= normal andalso Phase =/= reading of
                    true -> interrupted(Reason, Result);
                    false -> Result
                end,
            drain(Owner, worker_exited(Worker, Reason, Owner, Workers), Deadline, Next, Sockets);
        {'EXIT', Owner, Reason} when Reason =/= normal -> exit({socket_owner_stopped, Reason});
        {'EXIT', _, _} -> drain(Owner, Workers, Deadline, Result, Sockets);
        {sockets_done, {deadline, _} = Cutoff} ->
            maps:foreach(fun (Worker, _) -> exit(Worker, kill)
            end, Workers),
            Cutoff;
        {sockets_done, drained} -> drain(Owner, Workers, Deadline, Result, done);
        {sockets_done, interrupted} ->
            drain(Owner, Workers, Deadline, interrupted(owner, Result), done)
    end.

interrupted({echo_send_failed, econnreset}, _) -> peer_reset;
interrupted({echo_receive_failed, econnreset}, _) -> peer_reset;
interrupted({echo_drain_failed, econnreset}, _) -> peer_reset;
interrupted(_, peer_reset) -> peer_reset;
interrupted(_, _) -> interrupted.

worker_exited(Worker, Reason, Owner, Workers) ->
    #{Worker := {Sock, _}} = Workers,
    case Reason of
        normal -> Owner ! {close, Sock};
        _ -> Owner ! {abort, Sock}
    end,
    maps:remove(Worker, Workers).

%% Closing a busy inet port can wait behind its output; native close does not flush.
abort_socket(Sock) when is_integer(Sock) -> gen_tcp:close(Sock);
abort_socket(Sock) -> exit(Sock, kill).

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
%% once input is quiet. Only the socket owner can force a close at cutoff.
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

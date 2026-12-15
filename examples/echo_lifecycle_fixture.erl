-module(echo_lifecycle_fixture).
-export([run/0]).

%% Test driver for the local lifecycle API; the private working directory is its only control channel.
run() ->
    Probe = spawn(fun mailbox_only/0),
    ok = await_mailbox(Probe, erlang:monotonic_time(millisecond) + 2000),
    Probe ! done,
    io:format("lifecycle_ready~n", []),
    loop(#{}).

mailbox_only() ->
    receive
        done -> ok
    end.

await_mailbox(Pid, Deadline) ->
    case wait_kind(Pid) of
        mailbox -> ok;
        socket_io -> erlang:error(mailbox_misidentified_as_socket_io);
        _ ->
            case erlang:monotonic_time(millisecond) >= Deadline of
                true -> erlang:error(mailbox_probe_did_not_wait);
                false ->
                    receive
                    after
                        1 -> await_mailbox(Pid, Deadline)
                    end
            end
    end.

loop(State) ->
    receive
        {echo, _, {started, Acceptor, Owner}} ->
            io:format("started~n", []),
            loop(State#{acceptor => Acceptor, owner => Owner});
        {echo, Server, {worker, Worker, Sock}} ->
            #{server := Server} = State,
            case State of
                #{late_workers := Count} -> loop(State#{late_workers := Count + 1});
                _ ->
                    io:format("worker~n", []),
                    loop(State#{worker => Worker, socket => Sock, phase => reading, bytes => 0})
            end;
        {echo, _, {sending, Worker, Bytes}} ->
            case State of
                #{worker := Worker, bytes := Total} ->
                    loop(State#{phase := sending, bytes := Total + Bytes});
                _ -> loop(State)
            end;
        {echo, _, {reading, Worker}} ->
            case State of
                #{worker := Worker} -> loop(State#{phase := reading});
                _ -> loop(State)
            end;
        {echo, _, {stopping, Started}} ->
            io:format("stopping ~p ~p~n", [maps:get(phase, State), maps:get(bytes, State)]),
            loop(State#{stop_started => Started, late_workers => 0});
        {echo, _, {stopped, Result}} -> loop(State#{result => Result});
        {resume_expired_owner, Owner, Sock} ->
            {messages, Queued} = process_info(Owner, messages),
            true = lists:member({close, Sock}, Queued),
            true = erlang:apply(erlang, resume_process, [Owner]),
            io:format("owner_resumed_with_close_queued~n", []),
            loop(State);
        {trace, Owner, spawn, _, _} when is_map_key(paused_owner, State) ->
            exit({owner_started_close_after_cutoff, Owner});
        {trace, _, _, _} -> loop(State);
        {'DOWN', Ref, process, Pid, Reason} ->
            case State of
                #{server := Pid, server_ref := Ref} ->
                    Now = erlang:monotonic_time(millisecond),
                    Elapsed = Now - maps:get(stopped_at, State, Now),
                    {Result, Cutoff} = case maps:get(result, State, crashed) of
                            {deadline, End} -> {deadline, End - maps:get(stop_started, State)};
                            Other -> {Other, none}
                        end,
                    verify_no_late_close(State),
                    %% Stopping, worker events, and DOWN are ordered signals from the same server.
                    LateWorkers = maps:get(late_workers, State, 0),
                    io:format("server_down ~p ~p ~p ~p ~p~n", [Reason, Result, Elapsed, Cutoff, LateWorkers]),
                    loop(#{});
                #{worker := Pid, worker_ref := Ref} ->
                    io:format("worker_down ~p~n", [Reason]),
                    loop(State)
            end
    after
        1 ->
            case file:read_file("lifecycle-command") of
                {ok, <<>>} -> loop(State);
                {ok, Command} ->
                    ok = file:write_file("lifecycle-command", <<>>),
                    command(Command, State);
                {error, enoent} -> loop(State)
            end
    end.

command(<<"start">>, #{}) ->
    Observer = self(),
    {Server, Ref} = spawn_monitor(fun () -> echo_server:start(Observer)
            end),
    loop(#{server => Server, server_ref => Ref});
command(
    <<"state">>,
    State = #{acceptor := Acceptor, worker := Worker, phase := Phase, bytes := Bytes}
) ->
    io:format("state ~p ~p ~p ~p~n", [wait_kind(Acceptor), wait_kind(Worker), Phase, Bytes]),
    loop(State);
command(<<"limit-driver-buffer">>, State = #{socket := Sock}) ->
    ok =
        erlang:apply(inet, setopts, [
            Sock,
            [{sndbuf, 4096}, {high_watermark, 1048576}, {low_watermark, 524288}]
        ]),
    io:format("driver_buffer_limited~n", []),
    loop(State);
command(<<"driver-backlog">>, State = #{socket := Sock}) ->
    {ok, [{send_pend, Pending}]} = erlang:apply(inet, getstat, [Sock, [send_pend]]),
    io:format("driver_backlog ~p~n", [Pending]),
    loop(State);
command(<<"kill-worker">>, State = #{worker := Worker}) ->
    Ref = monitor(process, Worker),
    exit(Worker, kill),
    loop(State#{worker_ref => Ref});
command(<<"stop">>, State = #{server := Server}) ->
    Now = erlang:monotonic_time(millisecond),
    ok = echo_server:stop(Server),
    loop(State#{stopped_at => Now});
command(
    <<"pause-owner:", DeadlineMs/binary>>,
    State = #{owner := Owner, socket := Sock, stop_started := Started}
) ->
    true = erlang:apply(erlang, suspend_process, [Owner]),
    1 = erlang:apply(erlang, trace, [Owner, true, [procs]]),
    Expired = Started + binary_to_integer(DeadlineMs) + 1,
    erlang:send_after(max(0, Expired - erlang:monotonic_time(millisecond)), self(), {
        resume_expired_owner,
        Owner,
        Sock
    }),
    io:format("owner_paused~n", []),
    loop(State#{paused_owner => Owner});
command(<<"pause-admission">>, State = #{server := Server}) ->
    true = erlang:apply(erlang, suspend_process, [Server]),
    io:format("admission_paused~n", []),
    loop(State);
command(<<"admission-state">>, State = #{acceptor := Acceptor}) ->
    io:format("admission_state ~p~n", [wait_kind(Acceptor)]),
    loop(State);
command(<<"pause-stop">>, State = #{server := Server, stop_started := _}) ->
    true = erlang:apply(erlang, suspend_process, [Server]),
    {status, suspended} = process_info(Server, status),
    io:format("stop_paused~n", []),
    loop(State);
command(<<"resume-stop">>, State = #{server := Server}) ->
    true = erlang:apply(erlang, resume_process, [Server]),
    io:format("stop_resumed~n", []),
    loop(State);
command(<<"crash">>, State = #{server := Server}) ->
    exit(Server, kill),
    loop(State#{stopped_at => erlang:monotonic_time(millisecond)});
command(<<"finish">>, #{}) ->
    io:format("echo_lifecycle_complete~n", []),
    ok.

verify_no_late_close(#{paused_owner := Owner}) ->
    Ref = erlang:apply(erlang, trace_delivered, [all]),
    receive
        {trace, Owner, spawn, _, _} -> exit(owner_started_close_after_cutoff);
        {trace_delivered, all, Ref} -> ok
    after
        1000 -> exit(owner_trace_did_not_finish)
    end;
verify_no_late_close(_) -> ok.

wait_kind(Pid) ->
    case process_info(Pid, [status, current_stacktrace]) of
        [{status, Status}, {current_stacktrace, Trace}]
            when Status =:= waiting; Status =:= suspended ->
            %% Nera exposes Erlang receive frames but no frames for a suspended native BIF.
            case Trace =:= [] orelse lists:any(fun inet_frame/1, Trace) of
                true -> socket_io;
                false -> mailbox
            end;
        _ -> not_waiting
    end.

inet_frame({prim_inet, _, _, _}) -> true;
inet_frame({inet_tcp, _, _, _}) -> true;
inet_frame({gen_tcp, _, _, _}) -> true;
inet_frame(_) -> false.

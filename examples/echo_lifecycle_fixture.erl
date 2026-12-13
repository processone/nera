-module(echo_lifecycle_fixture).
-export([run/0]).

%% Test driver for the local lifecycle API; the private working directory is its only control channel.
run() ->
    io:format("lifecycle_ready~n", []),
    loop(#{}).

loop(State) ->
    receive
        {echo, _, {started, Acceptor}} ->
            io:format("started~n", []),
            loop(State#{acceptor => Acceptor});
        {echo, _, {worker, Worker}} ->
            io:format("worker~n", []),
            loop(State#{worker => Worker, phase => reading, bytes => 0});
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
        {echo, _, stopping} ->
            io:format("stopping ~p ~p~n", [maps:get(phase, State), maps:get(bytes, State)]),
            loop(State);
        {echo, _, {stopped, Result}} -> loop(State#{result => Result});
        {'DOWN', Ref, process, Pid, Reason} ->
            case State of
                #{server := Pid, server_ref := Ref} ->
                    Result = maps:get(result, State, crashed),
                    Elapsed = erlang:monotonic_time(millisecond) - maps:get(stopped_at, State),
                    io:format("server_down ~p ~p ~p~n", [Reason, Result, Elapsed]),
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
    io:format("state ~p ~p ~p ~p~n", [status(Acceptor), status(Worker), Phase, Bytes]),
    loop(State);
command(<<"kill-worker">>, State = #{worker := Worker}) ->
    Ref = monitor(process, Worker),
    exit(Worker, kill),
    loop(State#{worker_ref => Ref});
command(<<"stop">>, State = #{server := Server}) ->
    Now = erlang:monotonic_time(millisecond),
    ok = echo_server:stop(Server),
    loop(State#{stopped_at => Now});
command(<<"crash">>, State = #{server := Server}) ->
    exit(Server, kill),
    loop(State#{stopped_at => erlang:monotonic_time(millisecond)});
command(<<"finish">>, #{}) ->
    io:format("echo_lifecycle_complete~n", []),
    ok.

status(Pid) ->
    case process_info(Pid, status) of
        {status, Status} -> Status;
        Other -> Other
    end.

-module(tcp_accept_kill).
-export([test/0]).

%% EXPECT: accept_kill_ok
%% Killing waiting acceptors must free the blocking backend's workers and
%% leave the listener usable without a close or a wake-up connection.
test() ->
    Options = [binary, {active, false}],
    {ok, Listener} = gen_tcp:listen(0, [{ip, {127,0,0,1}} | Options]),
    {ok, Port} = inet:port(Listener),
    Waiters = [spawn_monitor(fun () -> gen_tcp:accept(Listener) end) || _ <- lists:seq(1, 8)],
    Deadline = erlang:monotonic_time(millisecond) + 5000,
    lists:foreach(fun ({Pid, _}) -> await_waiting(Pid, Deadline) end, Waiters),
    lists:foreach(fun ({Pid, _}) -> exit(Pid, kill) end, Waiters),
    lists:foreach(fun ({Pid, Ref}) -> await_killed(Pid, Ref) end, Waiters),

    {ok, Client} = gen_tcp:connect({127,0,0,1}, Port, Options),
    {ok, Accepted} = gen_tcp:accept(Listener),
    ok = gen_tcp:send(Client, <<"still listening">>),
    {ok, <<"still listening">>} = gen_tcp:recv(Accepted, 15, 2000),
    ok = gen_tcp:close(Client),
    ok = gen_tcp:close(Accepted),
    ok = gen_tcp:close(Listener),
    io:format("accept_kill_ok~n").

await_waiting(Pid, Deadline) ->
    case process_info(Pid, status) of
        {status, waiting} -> ok;
        _ ->
            case erlang:monotonic_time(millisecond) >= Deadline of
                true -> erlang:error({accept_not_waiting, Pid});
                false -> receive after 1 -> await_waiting(Pid, Deadline) end
            end
    end.

await_killed(Pid, Ref) ->
    receive
        {'DOWN', Ref, process, Pid, killed} -> ok;
        {'DOWN', Ref, process, Pid, Reason} -> erlang:error({unexpected_exit, Reason})
    after 5000 -> erlang:error({acceptor_not_killed, Pid})
    end.

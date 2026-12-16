%% EXPECT: tcp_recv_line_ok
%% Passive recv with length zero must return one complete line, as on BEAM.
-module(tcp_recv_line).
-export([test/0]).

test() ->
    ok = with_pair(fun queued_lines/2),
    ok = with_pair(fun partial_line/2),
    ok = with_pair(fun complete_pending_read/2),
    ok = with_pair(fun close_pending_read/2),
    io:format("tcp_recv_line_ok~n").

queued_lines(S, C) ->
    ok = gen_tcp:send(C, <<"STATUS\r\nQUIT\n\n">>),
    read(crlf, {ok, <<"STATUS\r\n">>}, gen_tcp:recv(S, 0, 1000)),
    read(lf, {ok, <<"QUIT\n">>}, gen_tcp:recv(S, 0)),
    read(empty, {ok, <<"\n">>}, gen_tcp:recv(S, 0, 1000)).

partial_line(S, C) ->
    ok = gen_tcp:send(C, <<"STATUS\r">>),
    read(poll, {error, timeout}, gen_tcp:recv(S, 0, 0)),
    Started = erlang:monotonic_time(millisecond),
    Waited = gen_tcp:recv(S, 0, 50),
    Elapsed = erlang:monotonic_time(millisecond) - Started,
    read(wait, {error, timeout}, Waited),
    read(wait_at_least_45_ms, true, Elapsed >= 45),
    ok = gen_tcp:send(C, <<"\nQUIT\nTAIL">>),
    ok = gen_tcp:close(C),
    read(resumed, {ok, <<"STATUS\r\n">>}, gen_tcp:recv(S, 0, 1000)),
    read(following, {ok, <<"QUIT\n">>}, gen_tcp:recv(S, 0, 1000)),
    read(unfinished_at_eof, {error, closed}, gen_tcp:recv(S, 0, 1000)).

complete_pending_read(S, C) ->
    ok = gen_tcp:send(C, <<"STATUS\r">>),
    Pid = start_pending_read(S),
    ok = gen_tcp:send(C, <<"\n">>),
    read(pending, {ok, <<"STATUS\r\n">>}, read_result(Pid)).

close_pending_read(S, _C) ->
    Pid = start_pending_read(S),
    ok = gen_tcp:close(S),
    read(local_close, {error, closed}, read_result(Pid)).

start_pending_read(S) ->
    Parent = self(),
    Pid = spawn_link(fun() -> Parent ! {line_result, self(), gen_tcp:recv(S, 0)} end),
    %% The reader only waits inside recv, so observing waiting cannot race
    %% ahead of the call and a successful result cannot come from its fast path.
    ok = await_waiting(Pid, erlang:monotonic_time(millisecond) + 2000),
    Pid.

await_waiting(Pid, Deadline) ->
    case process_info(Pid, status) of
        {status, waiting} -> ok;
        _ ->
            case erlang:monotonic_time(millisecond) >= Deadline of
                true -> erlang:error(line_read_never_waited);
                false -> receive after 1 -> ok end, await_waiting(Pid, Deadline)
            end
    end.

read_result(Pid) ->
    receive
        {line_result, Pid, Result} -> Result
    after 2000 -> erlang:error(line_read_never_completed)
    end.

read(Label, Expected, Actual) ->
    io:format("~w: ~p~n", [Label, Actual]),
    Expected = Actual,
    ok.

with_pair(F) ->
    {ok, L} = gen_tcp:listen(0, [{ip, {127,0,0,1}}, binary, {active, false}, {packet, line}]),
    {ok, Port} = inet:port(L),
    {ok, C} = gen_tcp:connect({127,0,0,1}, Port, [binary, {active, false}]),
    {ok, S} = gen_tcp:accept(L),
    ok = gen_tcp:close(L),
    try F(S, C)
    after
        gen_tcp:close(C),
        gen_tcp:close(S)
    end.

%% EXPECT: tcp_recv_line_ok
%% Passive recv with length zero must return one complete line, as on BEAM.
-module(tcp_recv_line).
-export([test/0]).

test() ->
    ok = with_pair(fun queued_lines/2),
    ok = with_pair(fun partial_line/2),
    io:format("tcp_recv_line_ok~n").

queued_lines(S, C) ->
    ok = gen_tcp:send(C, <<"STATUS\r\nQUIT\n\n">>),
    read(crlf, {ok, <<"STATUS\r\n">>}, gen_tcp:recv(S, 0, 1000)),
    read(lf, {ok, <<"QUIT\n">>}, gen_tcp:recv(S, 0)),
    read(empty, {ok, <<"\n">>}, gen_tcp:recv(S, 0, 1000)).

partial_line(S, C) ->
    ok = gen_tcp:send(C, <<"STATUS\r">>),
    read(poll, {error, timeout}, gen_tcp:recv(S, 0, 0)),
    read(wait, {error, timeout}, gen_tcp:recv(S, 0, 50)),
    ok = gen_tcp:send(C, <<"\nQUIT\nTAIL">>),
    ok = gen_tcp:close(C),
    read(resumed, {ok, <<"STATUS\r\n">>}, gen_tcp:recv(S, 0, 1000)),
    read(following, {ok, <<"QUIT\n">>}, gen_tcp:recv(S, 0, 1000)),
    read(unfinished_at_eof, {error, closed}, gen_tcp:recv(S, 0, 1000)).

read(Label, Expected, Actual) ->
    io:format("~w: ~p~n", [Label, Actual]),
    Expected = Actual,
    ok.

with_pair(F) ->
    {ok, L} = gen_tcp:listen(0, [binary, {active, false}, {packet, line}]),
    {ok, Port} = inet:port(L),
    {ok, C} = gen_tcp:connect({127,0,0,1}, Port, [binary, {active, false}]),
    {ok, S} = gen_tcp:accept(L),
    ok = gen_tcp:close(L),
    try F(S, C)
    after
        gen_tcp:close(C),
        gen_tcp:close(S)
    end.

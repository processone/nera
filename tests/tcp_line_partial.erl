%% EXPECT: tcp_line_partial_ok
%% Bytes of a line that an active {packet, line} socket has already read
%% start the next line, as on BEAM, whether the socket is then re-armed with
%% {active, once} or read with a passive gen_tcp:recv. Natively those bytes
%% were left behind: the line arrived without them, and they could start a
%% later line instead. At peer close the unfinished line is still dropped.
%% The pauses only let earlier bytes reach the server first; the expected
%% results are the same without them. Run this same fixture on native Nera
%% and BEAM.
-module(tcp_line_partial).
-export([test/0]).

test() ->
    ok = with_pair(fun once_partial_then_rearm/2),
    ok = with_pair(fun once_partial_then_recv/2),
    ok = with_pair(fun true_partial_then_recv/2),
    ok = with_pair(fun two_partial_reads/2),
    ok = with_pair(fun rearm_before_line_ends/2),
    [ok = with_pair(fun rearm_while_armed/2) || _ <- lists:seq(1, 10)],
    ok = with_pair(fun partial_then_raw_recv/2),
    ok = with_pair(fun partial_then_close_recv/2),
    ok = with_pair(fun partial_then_close_rearm/2),
    io:format("tcp_line_partial_ok~n").

%% {active, once} reads "abc"; the line ends while the socket is passive,
%% and the next {active, once} delivers the whole line.
once_partial_then_rearm(S, C) ->
    ok = inet:setopts(S, [{active, once}]),
    ok = gen_tcp:send(C, <<"abc">>),
    pause(),
    ok = inet:setopts(S, [{active, false}]),
    ok = gen_tcp:send(C, <<"def\n">>),
    pause(),
    ok = inet:setopts(S, [{active, once}]),
    <<"abcdef\n">> = next(S),
    none = next(S, 100),
    ok.

%% The same partial line read passively instead; the next line then arrives
%% without the old prefix.
once_partial_then_recv(S, C) ->
    ok = inet:setopts(S, [{active, once}]),
    ok = gen_tcp:send(C, <<"abc">>),
    pause(),
    ok = inet:setopts(S, [{active, false}]),
    ok = gen_tcp:send(C, <<"def\n">>),
    pause(),
    {ok, <<"abcdef\n">>} = gen_tcp:recv(S, 0, 2000),
    ok = inet:setopts(S, [{active, once}]),
    pause(),
    ok = gen_tcp:send(C, <<"ghi\n">>),
    <<"ghi\n">> = next(S),
    none = next(S, 100),
    ok.

%% {active, true} reads the partial line, then a passive recv ends it.
true_partial_then_recv(S, C) ->
    ok = inet:setopts(S, [{active, true}]),
    ok = gen_tcp:send(C, <<"abc">>),
    pause(),
    ok = inet:setopts(S, [{active, false}]),
    ok = gen_tcp:send(C, <<"def\r\n">>),
    pause(),
    {ok, <<"abcdef\r\n">>} = gen_tcp:recv(S, 0, 2000),
    none = next(S, 100),
    ok.

%% Two activations each read part of the line before it ends.
two_partial_reads(S, C) ->
    ok = inet:setopts(S, [{active, once}]),
    ok = gen_tcp:send(C, <<"ab">>),
    pause(),
    ok = inet:setopts(S, [{active, false}]),
    ok = gen_tcp:send(C, <<"cd">>),
    pause(),
    ok = inet:setopts(S, [{active, once}]),
    pause(),
    ok = inet:setopts(S, [{active, false}]),
    ok = gen_tcp:send(C, <<"e\n">>),
    pause(),
    ok = inet:setopts(S, [{active, once}]),
    <<"abcde\n">> = next(S),
    none = next(S, 100),
    ok.

%% Re-armed while the line is still unfinished; the rest arrives afterwards
%% with the next line, which stays for a passive recv.
rearm_before_line_ends(S, C) ->
    ok = inet:setopts(S, [{active, once}]),
    ok = gen_tcp:send(C, <<"abc">>),
    pause(),
    ok = inet:setopts(S, [{active, false}]),
    ok = gen_tcp:send(C, <<"de">>),
    pause(),
    ok = inet:setopts(S, [{active, once}]),
    pause(),
    ok = gen_tcp:send(C, <<"f\nnext\n">>),
    <<"abcdef\n">> = next(S),
    {ok, <<"next\n">>} = gen_tcp:recv(S, 0, 2000),
    ok.

%% Re-armed while still armed, just after the rest of the line arrives: the
%% line keeps the start the first activation read. Natively the start was
%% lost only when the re-arm read the rest before the earlier activation
%% did, about two connections in five, so test/0 runs this on ten.
rearm_while_armed(S, C) ->
    ok = inet:setopts(S, [{active, once}]),
    ok = gen_tcp:send(C, <<"abc">>),
    pause(),
    ok = gen_tcp:send(C, <<"def\n">>),
    ok = inet:setopts(S, [{active, once}]),
    <<"abcdef\n">> = next(S),
    none = next(S, 20),
    ok.

%% Switched to raw mode, a passive recv returns the buffered start first.
partial_then_raw_recv(S, C) ->
    ok = inet:setopts(S, [{active, once}]),
    ok = gen_tcp:send(C, <<"abc">>),
    pause(),
    ok = inet:setopts(S, [{active, false}, {packet, raw}]),
    ok = gen_tcp:send(C, <<"def\n">>),
    pause(),
    {ok, <<"abc">>} = gen_tcp:recv(S, 0, 2000),
    {ok, <<"def\n">>} = gen_tcp:recv(S, 0, 2000),
    ok.

%% BEAM drops an unfinished line at peer close, also when part of it was
%% read in active mode: a passive recv reports the close.
partial_then_close_recv(S, C) ->
    ok = inet:setopts(S, [{active, once}]),
    ok = gen_tcp:send(C, <<"abc">>),
    pause(),
    ok = inet:setopts(S, [{active, false}]),
    ok = gen_tcp:close(C),
    pause(),
    {error, closed} = gen_tcp:recv(S, 0, 2000),
    none = next(S, 100),
    ok.

%% The same close seen by a later {active, once}: only tcp_closed arrives.
partial_then_close_rearm(S, C) ->
    ok = inet:setopts(S, [{active, once}]),
    ok = gen_tcp:send(C, <<"abc">>),
    pause(),
    ok = inet:setopts(S, [{active, false}]),
    ok = gen_tcp:close(C),
    pause(),
    ok = inet:setopts(S, [{active, once}]),
    receive
        {tcp_closed, S} -> ok;
        Other -> erlang:error({unexpected, Other})
    after 2000 -> erlang:error(no_close)
    end,
    none = next(S, 100),
    ok.

with_pair(F) ->
    {ok, LSock} = gen_tcp:listen(0, [{ip, {127,0,0,1}}, {active, false}, binary, {packet, line}]),
    {ok, Port} = inet:port(LSock),
    {ok, C} = gen_tcp:connect({127,0,0,1}, Port, [{active, false}, binary]),
    {ok, S} = gen_tcp:accept(LSock),
    ok = gen_tcp:close(LSock),
    ok = F(S, C),
    %% A successful re-arm can leave S active. Closing it before the peer
    %% stops teardown from leaving a tcp_closed message for the next pair.
    ok = gen_tcp:close(S),
    gen_tcp:close(C),
    ok.

next(S) ->
    case next(S, 2000) of
        none -> erlang:error({no_line, S});
        Data -> Data
    end.

next(S, Timeout) ->
    receive
        {tcp, S, Data} -> Data;
        {tcp_closed, S} -> erlang:error({tcp_closed, S});
        {tcp_error, S, Reason} -> erlang:error({tcp_error, Reason})
    after Timeout -> none
    end.

pause() ->
    receive after 50 -> ok end.

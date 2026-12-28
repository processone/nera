%% EXPECT: tcp_send_timeout_ok
%% NERA-783: gen_tcp:send honours the send_timeout option. A send that a peer
%% which stopped reading holds past the timeout returns {error, timeout}.
%% Same program and output on BEAM.
-module(tcp_send_timeout).
-export([test/0]).

test() ->
    Opts = [binary, {active, false}],
    {ok, Listener} = gen_tcp:listen(0, [{ip, {127,0,0,1}}, {send_timeout, 321} | Opts]),
    {ok, Port} = inet:port(Listener),
    {ok, Plain} = gen_tcp:connect({127,0,0,1}, Port, Opts),
    {ok, Accepted} = gen_tcp:accept(Listener),
    {ok, Writer} = gen_tcp:connect({127,0,0,1}, Port, [{send_timeout, 200} | Opts]),
    %% The peer of Writer never reads.
    {ok, Stalled} = gen_tcp:accept(Listener),
    try
        {ok, [{send_timeout, infinity}]} = inet:getopts(Plain, [send_timeout]),
        {ok, [{send_timeout, 321}]} = inet:getopts(Accepted, [send_timeout]),
        {ok, [{send_timeout, 200}]} = inet:getopts(Writer, [send_timeout]),
        {error, einval} = inet:setopts(Writer, [{send_timeout, -1}]),
        {error, einval} = inet:setopts(Writer, [{send_timeout, soon}]),
        {ok, [{send_timeout, 200}]} = inet:getopts(Writer, [send_timeout]),
        ok = inet:setopts(Plain, [{send_timeout, infinity}]),
        {ok, [{send_timeout, infinity}]} = inet:getopts(Plain, [send_timeout]),
        badarg = refused(fun() -> gen_tcp:connect({127,0,0,1}, Port, [{send_timeout, soon}]) end),
        badarg = refused(fun() -> gen_tcp:listen(0, [{send_timeout, -5}]) end),

        Record = <<"field=account&state=enabled\r\n">>,
        Chunk = binary:copy(Record, 2000),
        First = fill(Writer, Chunk, 0),
        true = First >= 180 andalso First < 5000 orelse erlang:error({first_wait, First}),
        %% A changed timeout applies to the next send, which the peer still holds.
        ok = inet:setopts(Writer, [{send_timeout, 600}]),
        {Second, {error, timeout}} = timed(fun() -> gen_tcp:send(Writer, Chunk) end),
        true = Second >= 500 andalso Second < 5000 orelse erlang:error({second_wait, Second})
    after
        %% The stalled peer goes first: BEAM's close of a socket with queued
        %% output waits until the peer takes it.
        [gen_tcp:close(S) || S <- [Stalled, Writer, Plain, Accepted, Listener]]
    end,
    io:format("tcp_send_timeout_ok~n").

%% Sends until one send times out and returns how long that send waited.
%% Every send before it completes: nothing drains the peer's buffer, so a
%% send either fits at once or waits until its timeout.
fill(_Socket, _Chunk, Sent) when Sent > 20000 ->
    erlang:error(peer_never_stalled);
fill(Socket, Chunk, Sent) ->
    case timed(fun() -> gen_tcp:send(Socket, Chunk) end) of
        {_, ok} -> fill(Socket, Chunk, Sent + 1);
        {Waited, {error, timeout}} -> Waited;
        {_, Other} -> erlang:error({send_result, Sent, Other})
    end.

timed(Fun) ->
    Start = erlang:monotonic_time(millisecond),
    Result = Fun(),
    {erlang:monotonic_time(millisecond) - Start, Result}.

refused(Fun) ->
    try Fun() of
        Result -> {accepted, Result}
    catch
        _:badarg -> badarg
    end.

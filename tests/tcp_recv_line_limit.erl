%% EXPECT: tcp_recv_line_limit_ok
%% Nera rejects passive lines above 300,000 bytes without returning a prefix.
-module(tcp_recv_line_limit).
-export([test/0]).

test() ->
    {ok, L} = gen_tcp:listen(0, [{ip, {127,0,0,1}}, binary, {active, false}, {packet, line}]),
    {ok, Port} = inet:port(L),
    {ok, C} = gen_tcp:connect({127,0,0,1}, Port, [binary, {active, false}]),
    {ok, S} = gen_tcp:accept(L),
    ok = gen_tcp:close(L),
    try check_limit(S, C)
    after
        gen_tcp:close(C),
        gen_tcp:close(S)
    end,
    io:format("tcp_recv_line_limit_ok~n").

check_limit(S, C) ->
    Name = <<"X-Trace: ">>,
    Padding = binary:copy(<<"T">>, 300000 - byte_size(Name) - 2),
    LimitLine = <<Name/binary, Padding/binary, "\r\n">>,
    Oversized = <<Name/binary, Padding/binary, "END">>,
    spawn_link(fun() ->
        ok = gen_tcp:send(C, LimitLine),
        ok = gen_tcp:send(C, Oversized)
    end),
    {ok, LimitLine} = gen_tcp:recv(S, 0, 2000),
    io:format("boundary: {ok, ~p bytes}~n", [byte_size(LimitLine)]),
    TooLarge = gen_tcp:recv(S, 0, 2000),
    io:format("oversized: ~p~n", [result_summary(TooLarge)]),
    {error, emsgsize} = TooLarge,
    {error, emsgsize} = gen_tcp:recv(S, 0, 2000),
    ok = inet:setopts(S, [{packet, raw}]),
    {ok, Oversized} = gen_tcp:recv(S, byte_size(Oversized), 2000),
    io:format("raw recovery: ~p bytes~n", [byte_size(Oversized)]).

result_summary({ok, Bin}) -> {ok, byte_size(Bin)};
result_summary(Error) -> Error.

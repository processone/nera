%% EXPECT: inet_sockets_ok
%% The inet and gen_tcp calls Ranch, Cowboy and the HTTP clients make beyond
%% listen/accept/send/recv: addresses, options, counters, half-close, unread
%% data, accept and connect timeouts, name lookup and timers. Each expectation
%% is also asserted on BEAM: this module runs unchanged under erlc and erl.
-module(inet_sockets).
-export([test/0]).

test() ->
    ok = connection(),
    ok = accept_timeout(),
    ok = lookups(),
    ok = timers(),
    ok = misc(),
    io:format("inet_sockets_ok~n"),
    halt(0).

connection() ->
    {ok, L} = gen_tcp:listen(0, [{ip, {127, 0, 0, 1}}, {active, false}, binary]),
    {ok, Port} = inet:port(L),
    {ok, {{127, 0, 0, 1}, Port}} = inet:sockname(L),
    {ok, C} = gen_tcp:connect({127, 0, 0, 1}, Port, [{active, false}, binary], 2000),
    {ok, S} = gen_tcp:accept(L, 2000),
    {ok, {{127, 0, 0, 1}, Port}} = inet:peername(C),
    {ok, {{127, 0, 0, 1}, ClientPort}} = inet:peername(S),
    {ok, {{127, 0, 0, 1}, ClientPort}} = inet:sockname(C),
    {ok, [{active, false}, {packet, 0}, {mode, binary}]} =
        inet:getopts(S, [active, packet, mode]),
    ok = inet:setopts(S, [{nodelay, true}, {keepalive, true}]),
    {ok, [{nodelay, true}, {keepalive, true}]} = inet:getopts(S, [nodelay, keepalive]),
    {error, einval} = inet:getopts(S, [no_such_option]),
    ok = gen_tcp:send(C, <<"hello">>),
    {ok, <<"hello">>} = gen_tcp:recv(S, 5, 2000),
    {ok, Sent} = inet:getstat(C, [send_oct, send_cnt]),
    [{send_oct, 5}, {send_cnt, 1}] = Sent,
    {ok, [{recv_oct, 5}, {recv_cnt, RecvCnt}]} = inet:getstat(S, [recv_oct, recv_cnt]),
    true = RecvCnt >= 1,
    {ok, All} = inet:getstat(S),
    [recv_oct, recv_cnt, recv_max, recv_avg, recv_dvi,
     send_oct, send_cnt, send_max, send_avg, send_pend] = [K || {K, _} <- All],
    ok = gen_tcp:unrecv(S, <<"ab">>),
    {ok, <<"ab">>} = gen_tcp:recv(S, 2, 2000),
    ok = gen_tcp:shutdown(C, write),
    ok = gen_tcp:send(S, <<"late">>),
    {ok, <<"late">>} = gen_tcp:recv(C, 4, 2000),
    {error, closed} = gen_tcp:recv(S, 1, 2000),
    ok = gen_tcp:close(C),
    ok = gen_tcp:close(S),
    ok = gen_tcp:close(L),
    {error, _} = inet:peername(L),
    ok.

accept_timeout() ->
    {ok, L} = gen_tcp:listen(0, [{ip, {127, 0, 0, 1}}, {active, false}, binary]),
    {ok, Port} = inet:port(L),
    {error, timeout} = gen_tcp:accept(L, 50),
    Parent = self(),
    spawn_link(fun() ->
        receive after 100 -> ok end,
        {ok, C} = gen_tcp:connect({127, 0, 0, 1}, Port, [binary, {active, false}]),
        ok = gen_tcp:send(C, <<"x">>),
        Parent ! {sent, self()},
        receive stop -> gen_tcp:close(C) end
    end),
    {ok, S} = gen_tcp:accept(L, 5000),
    {ok, <<"x">>} = gen_tcp:recv(S, 1, 2000),
    ok = gen_tcp:controlling_process(S, self()),
    Client = receive {sent, Pid} -> Pid after 2000 -> exit(no_client) end,
    {error, timeout} = gen_tcp:accept(L, 0),
    ok = gen_tcp:close(S),
    ok = gen_tcp:close(L),
    {error, closed} = gen_tcp:accept(L, 10),
    Client ! stop,
    {error, econnrefused} = gen_tcp:connect({127, 0, 0, 1}, Port, [], 1000),
    ok.

lookups() ->
    {ok, {127, 0, 0, 1}} = inet:getaddr("127.0.0.1", inet),
    {ok, {1, 2, 3, 4}} = inet:getaddr({1, 2, 3, 4}, inet),
    {ok, [{1, 2, 3, 4}]} = inet:getaddrs({1, 2, 3, 4}, inet),
    {ok, Local} = inet:getaddrs("localhost", inet),
    true = lists:member({127, 0, 0, 1}, Local),
    {ok, {127, 0, 0, 1}} = inet:getaddr(localhost, inet),
    {error, nxdomain} = inet:getaddr("no-such-host.invalid", inet),
    {ok, Host} = inet:gethostbyname("localhost"),
    hostent = element(1, Host),
    true = lists:member({127, 0, 0, 1}, element(6, Host)),
    {ok, [#{family := inet, socktype := stream, protocol := tcp,
            addr := #{family := inet, addr := {127, 0, 0, 1}, port := 80}}]} =
        {ok, [A || #{socktype := stream, family := inet} = A <- element(2, net:getaddrinfo("127.0.0.1", "80"))]},
    ok.

timers() ->
    false = inet:start_timer(infinity),
    infinity = inet:timeout(false),
    false = inet:stop_timer(false),
    Timer = inet:start_timer(60000),
    Left = inet:timeout(Timer),
    true = is_integer(Left) andalso Left > 0 andalso Left =< 60000,
    _ = inet:stop_timer(Timer),
    ok.

misc() ->
    "connection refused" = inet:format_error(econnrefused),
    "invalid port state" = inet:format_error(exbadport),
    {ok, [_ | _]} = inet:gethostname(),
    [_ | _] = inet_db:gethostname(),
    [native] = inet_db:res_option(lookup),
    {ok, Interfaces} = inet:getifaddrs(),
    true = lists:any(fun({_, Fields}) ->
                         lists:member({addr, {127, 0, 0, 1}}, Fields)
                     end, Interfaces),
    Data = binary:copy(<<"nera interop ">>, 100),
    Zlib = zlib:compress(Data),
    true = byte_size(Zlib) < byte_size(Data),
    Data = inflate(Zlib, 15),
    Gzip = zlib:gzip(Data),
    %% A gzip member is a 10-byte header, raw deflate data and an 8-byte trailer
    %% ending in the input size.
    <<16#1f, 16#8b, 8, _:7/binary, Rest/binary>> = Gzip,
    Deflated = binary:part(Rest, 0, byte_size(Rest) - 8),
    Size = byte_size(Data),
    <<_:4/binary, Size:32/little>> = binary:part(Rest, byte_size(Rest), -8),
    Data = inflate(Deflated, -15),
    ok.

inflate(Compressed, WindowBits) ->
    Z = zlib:open(),
    ok = zlib:inflateInit(Z, WindowBits),
    Out = iolist_to_binary(zlib:inflate(Z, Compressed)),
    ok = zlib:inflateEnd(Z),
    zlib:close(Z),
    Out.

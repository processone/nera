%% EXPECT: gen_udp_passive_ok
%% gen_udp basics Ranch-era libraries use: open a datagram socket, send to it,
%% receive with and without a timeout, connect it, and close it. Each
%% expectation is also asserted on BEAM: this module runs unchanged under
%% erlc and erl.
-module(gen_udp_passive).
-export([test/0]).

test() ->
    {ok, Server} = gen_udp:open(0, [binary, {active, false}, {ip, {127, 0, 0, 1}}]),
    {ok, {{127, 0, 0, 1}, ServerPort}} = inet:sockname(Server),
    {ok, Client} = gen_udp:open(0, [binary, {active, false}, {ip, {127, 0, 0, 1}}]),
    {ok, {{127, 0, 0, 1}, ClientPort}} = inet:sockname(Client),
    {error, timeout} = gen_udp:recv(Server, 0, 50),
    ok = gen_udp:send(Client, {127, 0, 0, 1}, ServerPort, <<"ping">>),
    {ok, {{127, 0, 0, 1}, ClientPort, <<"ping">>}} = gen_udp:recv(Server, 0, 2000),
    ok = gen_udp:send(Client, "127.0.0.1", ServerPort, [<<"a">>, "bc"]),
    {ok, {_, _, <<"abc">>}} = gen_udp:recv(Server, 0, 2000),
    ok = gen_udp:connect(Client, {127, 0, 0, 1}, ServerPort),
    ok = gen_udp:send(Server, {127, 0, 0, 1}, ClientPort, <<"pong">>),
    {ok, {_, ServerPort, <<"pong">>}} = gen_udp:recv(Client, 4),
    ok = gen_udp:close(Client),
    {ok, Client2} = gen_udp:open(0, [binary, {active, false}, {ip, {127, 0, 0, 1}}]),
    ok = gen_udp:controlling_process(Server, self()),
    Self = self(),
    spawn_link(fun() ->
        receive after 50 -> ok end,
        ok = gen_udp:send(Client2, {127, 0, 0, 1}, ServerPort, <<"late">>),
        Self ! sent
    end),
    {ok, {_, _, <<"late">>}} = gen_udp:recv(Server, 0, infinity),
    receive sent -> ok end,
    {ok, List} = gen_udp:open(0, [{active, false}, {ip, {127, 0, 0, 1}}]),
    {ok, {_, ListPort}} = inet:sockname(List),
    ok = gen_udp:send(Client2, {127, 0, 0, 1}, ListPort, <<"xy">>),
    {ok, {_, _, "xy"}} = gen_udp:recv(List, 0, 2000),
    ok = gen_udp:close(List),
    ok = gen_udp:close(Client2),
    ok = gen_udp:close(Server),
    io:format("gen_udp_passive_ok~n"),
    halt(0).

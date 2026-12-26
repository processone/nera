%% EXPECT: inet_accept_native_ok
%% Finite accept/2 on Nera: clients already queued are taken even with a zero
%% timeout, in order, and an empty queue answers timeout at once. BEAM can race
%% on accept(L, 0) for a just-connected client, so only Nera is required to
%% pass here; inet_sockets covers the same calls with real timeouts on both.
-module(inet_accept_native).
-export([test/0]).

test() ->
    {ok, L} = gen_tcp:listen(0, [{ip, {127, 0, 0, 1}}, {active, false}, binary]),
    {ok, Port} = inet:port(L),
    {error, timeout} = gen_tcp:accept(L, 0),
    {ok, C1} = gen_tcp:connect({127, 0, 0, 1}, Port, [binary, {active, false}]),
    {ok, C2} = gen_tcp:connect({127, 0, 0, 1}, Port, [binary, {active, false}]),
    ok = gen_tcp:send(C1, <<"1">>),
    ok = gen_tcp:send(C2, <<"2">>),
    {ok, S1} = gen_tcp:accept(L, 0),
    {ok, S2} = gen_tcp:accept(L, 0),
    {ok, <<"1">>} = gen_tcp:recv(S1, 1, 2000),
    {ok, <<"2">>} = gen_tcp:recv(S2, 1, 2000),
    {error, timeout} = gen_tcp:accept(L, 0),
    [ok = gen_tcp:close(X) || X <- [C1, C2, S1, S2, L]],
    io:format("inet_accept_native_ok~n").

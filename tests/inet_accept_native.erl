%% EXPECT: inet_accept_native_ok
-module(inet_accept_native).
-export([test/0]).

test() ->
    {ok, L} = gen_tcp:listen(0, [{ip, {127, 0, 0, 1}}, {active, false}, binary]),
    {ok, Port} = inet:port(L),
    {error, timeout} = gen_tcp:accept(L, 0),
    {ok, C} = gen_tcp:connect({127, 0, 0, 1}, Port, [binary, {active, false}]),
    ok = gen_tcp:send(C, <<"1">>),
    %% Client connect and send can finish before the listener can accept the
    %% peer. Wait for it before testing a zero-timeout poll on the drained queue.
    {ok, S} = gen_tcp:accept(L, 2000),
    {ok, <<"1">>} = gen_tcp:recv(S, 1, 2000),
    {error, timeout} = gen_tcp:accept(L, 0),
    [ok = gen_tcp:close(X) || X <- [C, S, L]],
    %% A closed listener distinguishes a real poll from returning timeout
    %% without even trying to accept.
    {error, closed} = gen_tcp:accept(L, 0),
    io:format("inet_accept_native_ok~n").

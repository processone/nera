%% EXPECT: tcp_listen_port_option_ok
-module(tcp_listen_port_option).
-export([test/0]).

%% gen_tcp:listen(Port, Opts) takes {port, P} from Opts over Port, as OTP
%% does. Ranch 2.5.0 calls listen(0, [{port, 8080} | Opts]).

test() ->
    P = free_port(),
    {ok, L1} = gen_tcp:listen(0, [{ip, {127,0,0,1}}, {port, P}]),
    {ok, P} = inet:port(L1),
    ok = connects(P),
    ok = gen_tcp:close(L1),

    Q = free_port(),
    {ok, L2} = gen_tcp:listen(P, [{ip, {127,0,0,1}}, {port, Q}]),
    {ok, Q} = inet:port(L2),
    ok = gen_tcp:close(L2),

    %% With no {port, _} option the argument still decides.
    {ok, L3} = gen_tcp:listen(Q, [{ip, {127,0,0,1}}]),
    {ok, Q} = inet:port(L3),
    ok = gen_tcp:close(L3),

    %% The option's port is not an ephemeral fallback when port 0 is the argument.
    {ok, L4} = gen_tcp:listen(0, [{ip, {127,0,0,1}}]),
    {ok, Port4} = inet:port(L4),
    true = Port4 > 0,
    ok = gen_tcp:close(L4),
    io:format("tcp_listen_port_option_ok~n").

free_port() ->
    {ok, L} = gen_tcp:listen(0, [{ip, {127,0,0,1}}]),
    {ok, P} = inet:port(L),
    ok = gen_tcp:close(L),
    P.

connects(P) ->
    {ok, C} = gen_tcp:connect({127,0,0,1}, P, []),
    ok = gen_tcp:close(C).

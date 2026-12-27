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
    R = free_port(),
    {ok, L3} = gen_tcp:listen(R, [{ip, {127,0,0,1}}]),
    {ok, R} = inet:port(L3),
    ok = gen_tcp:close(L3),

    %% Only the winning port has to be in range; the argument must be an integer.
    Free = free_port(),
    {ok, L5} = gen_tcp:listen(99999, [{ip, {127,0,0,1}}, {port, Free}]),
    {ok, Free} = inet:port(L5),
    ok = gen_tcp:close(L5),
    Free6 = free_port(),
    {ok, L6} = gen_tcp:listen(Free6, [{ip, {127,0,0,1}}, {port, 99999}, {port, Free6}]),
    ok = gen_tcp:close(L6),
    ok = bad(Free, [{ip, {127,0,0,1}}, {port, Free}, {port, 99999}]),
    ok = bad(99999, [{ip, {127,0,0,1}}]),
    %% A boxed integer argument is an integer: the valid option wins, and
    %% without one the argument is out of range.
    Free7 = free_port(),
    {ok, L7} = gen_tcp:listen(1 bsl 80, [{ip, {127,0,0,1}}, {port, Free7}]),
    ok = gen_tcp:close(L7),
    ok = bad(1 bsl 80, [{ip, {127,0,0,1}}]),
    ok = bad(not_a_port, [{ip, {127,0,0,1}}, {port, Free}]),

    %% The option's port is not an ephemeral fallback when port 0 is the argument.
    {ok, L4} = gen_tcp:listen(0, [{ip, {127,0,0,1}}]),
    {ok, Port4} = inet:port(L4),
    true = Port4 > 0,
    ok = gen_tcp:close(L4),
    io:format("tcp_listen_port_option_ok~n").

%% A UDP socket held open names a number no TCP listener of this program
%% uses. Closing a TCP listener releases its port later than the call
%% returns, so a closed listener's port is not free to bind at once.
free_port() ->
    {ok, U} = gen_udp:open(0, []),
    {ok, {_, P}} = inet:sockname(U),
    put({held, P}, U),
    P.

connects(P) ->
    {ok, C} = gen_tcp:connect({127,0,0,1}, P, []),
    ok = gen_tcp:close(C).

bad(Port, Opts) ->
    try gen_tcp:listen(Port, Opts) of
        Other -> erlang:error({listen_should_fail, Other})
    catch
        _:badarg -> ok
    end.

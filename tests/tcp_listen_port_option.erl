%% EXPECT: tcp_listen_port_option_ok
-module(tcp_listen_port_option).
-export([test/0]).

%% gen_tcp:listen(Port, Opts) takes {port, P} from Opts over Port, as OTP
%% does. Ranch 2.5.0 calls listen(0, [{port, 8080} | Opts]).

test() ->
    Lo = {ip, {127,0,0,1}},
    {L1, P} = on_free_port(fun(Port) -> gen_tcp:listen(0, [Lo, {port, Port}]) end),
    {ok, P} = inet:port(L1),
    ok = connects(P),
    ok = gen_tcp:close(L1),

    %% The argument is ignored when the option names a port; the two differ.
    {L2, Q} = on_free_port(fun(Port) ->
                                   Port =/= P andalso gen_tcp:listen(P, [Lo, {port, Port}])
                           end),
    {ok, Q} = inet:port(L2),
    ok = gen_tcp:close(L2),

    %% With no {port, _} option the argument still decides.
    {L3, R} = on_free_port(fun(Port) -> gen_tcp:listen(Port, [Lo]) end),
    {ok, R} = inet:port(L3),
    ok = gen_tcp:close(L3),

    %% Only the winning port has to be in range; the argument must be an integer.
    {L5, Free} = on_free_port(fun(Port) -> gen_tcp:listen(99999, [Lo, {port, Port}]) end),
    {ok, Free} = inet:port(L5),
    ok = gen_tcp:close(L5),
    {L6, _} = on_free_port(fun(Port) -> gen_tcp:listen(Port, [Lo, {port, 99999}, {port, Port}]) end),
    ok = gen_tcp:close(L6),
    ok = bad(Free, [Lo, {port, Free}, {port, 99999}]),
    ok = bad(99999, [Lo]),
    %% A boxed integer argument is an integer: the valid option wins, and
    %% without one the argument is out of range.
    {L7, _} = on_free_port(fun(Port) -> gen_tcp:listen(1 bsl 80, [Lo, {port, Port}]) end),
    ok = gen_tcp:close(L7),
    ok = bad(1 bsl 80, [Lo]),
    ok = bad(not_a_port, [Lo, {port, Free}]),

    %% The option's port is not an ephemeral fallback when port 0 is the argument.
    {ok, L4} = gen_tcp:listen(0, [Lo]),
    {ok, Port4} = inet:port(L4),
    true = Port4 > 0,
    ok = gen_tcp:close(L4),
    io:format("tcp_listen_port_option_ok~n").

%% Try ports from the dynamic range until a TCP listen succeeds. Another
%% program's listener, or one this program just closed, can hold a port a
%% moment (eaddrinuse). Windows answers eacces for a port inside a range it
%% has excluded for its own services, which `netsh int ipv4 show
%% excludedportrange protocol=tcp` lists and which differ from one machine
%% and boot to the next. Only those two errors move on, and only a bounded
%% number of times; any other error still fails the test.
on_free_port(Listen) -> on_free_port(Listen, 40).

on_free_port(_Listen, 0) -> erlang:error(no_free_tcp_port);
on_free_port(Listen, Tries) ->
    Port = 20000 + rand:uniform(30000),
    case Listen(Port) of
        {ok, L} -> {L, Port};
        {error, eaddrinuse} -> on_free_port(Listen, Tries - 1);
        {error, eacces} -> on_free_port(Listen, Tries - 1);
        false -> on_free_port(Listen, Tries - 1)
    end.

connects(P) ->
    {ok, C} = gen_tcp:connect({127,0,0,1}, P, []),
    ok = gen_tcp:close(C).

bad(Port, Opts) ->
    try gen_tcp:listen(Port, Opts) of
        Other -> erlang:error({listen_should_fail, Other})
    catch
        _:badarg -> ok
    end.

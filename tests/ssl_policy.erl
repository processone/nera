%% EXPECT: ssl_policy_ok
%% Nera's ssl client refuses certificate rules it cannot apply, and the close and
%% initial-option calls that must leave the caller's socket alone. BEAM accepts
%% and applies these rules, so this module runs on Nera only.
-module(ssl_policy).
-export([test/0]).

test() ->
    ok = ssl:start(),
    unsupported_rules(),
    neutral_values(),
    rejected_upgrade(),
    close_calls(),
    io:format("ssl_policy_ok~n").

%% Nothing listens on the port: a rule that is refused answers before any
%% connection is tried, and one that is accepted reaches econnrefused.
unsupported_rules() ->
    P = closed_port(),
    Base = [{verify, verify_none}],
    Fun = fun(_, _, State) -> {valid, State} end,
    {error, {options, {verify_fun, _}}} = ssl:connect("127.0.0.1", P, [{verify_fun, {Fun, []}} | Base], 2000),
    {error, {options, {depth, 2}}} = ssl:connect("127.0.0.1", P, [{depth, 2} | Base], 2000),
    {error, {options, {crl_check, true}}} = ssl:connect("127.0.0.1", P, [{crl_check, true} | Base], 2000),
    {error, {options, {partial_chain, _}}} =
        ssl:connect("127.0.0.1", P, [{partial_chain, fun(_) -> unknown_ca end} | Base], 2000),
    {error, {options, {signature_algs, _}}} =
        ssl:connect("127.0.0.1", P, [{signature_algs, [{sha256, rsa}]} | Base], 2000),
    {error, {options, {customize_hostname_check, [{match_fun, _}]}}} =
        ssl:connect("127.0.0.1", P, [{customize_hostname_check, [{match_fun, fun(_, _) -> true end}]} | Base], 2000),
    ok.

%% Windows retries a refused loopback connect for about 2 s before it answers,
%% so the wait leaves room for that; elsewhere the refusal is at once.
neutral_values() ->
    P = closed_port(),
    {error, econnrefused} =
        ssl:connect("127.0.0.1", P, [{verify, verify_none}, {crl_check, false}, {customize_hostname_check, []}], 10000),
    ok.

%% Active counts that only fail when applied in order are refused before the
%% caller's TCP socket is touched, and the socket stays open and unchanged.
rejected_upgrade() ->
    {ok, L} = gen_tcp:listen(0, [{ip, {127, 0, 0, 1}}, binary, {active, false}]),
    {ok, Port} = inet:port(L),
    {ok, Tcp} = gen_tcp:connect("127.0.0.1", Port, [binary, {active, false}, {nodelay, false}]),
    {error, {options, {active, 32767}}} =
        ssl:connect(Tcp, [{verify, verify_none}, {nodelay, true}, {active, 32767}, {active, 32767}], 2000),
    {ok, [{nodelay, false}]} = inet:getopts(Tcp, [nodelay]),
    {ok, _} = inet:peername(Tcp),
    ok = gen_tcp:close(Tcp),
    ok = gen_tcp:close(L).

%% Handing the TCP socket back needs a downgrade, which is refused without
%% closing anything.
close_calls() ->
    {ok, L} = gen_tcp:listen(0, [{ip, {127, 0, 0, 1}}, binary, {active, false}]),
    {ok, Port} = inet:port(L),
    Self = self(),
    spawn(fun() -> {ok, C} = gen_tcp:accept(L), Self ! {accepted, C} end),
    {ok, Tcp} = gen_tcp:connect("127.0.0.1", Port, [binary, {active, false}]),
    receive {accepted, C} -> ok = gen_tcp:close(C) end,
    {error, {not_supported, tls_downgrade}} = ssl:close({sslsocket, Tcp, self()}, {self(), 1000}),
    {ok, _} = inet:peername(Tcp),
    ok = gen_tcp:close(Tcp),
    ok = gen_tcp:close(L).

closed_port() ->
    {ok, L} = gen_tcp:listen(0, [{ip, {127, 0, 0, 1}}]),
    {ok, Port} = inet:port(L),
    ok = gen_tcp:close(L),
    Port.

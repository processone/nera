%% EXPECT: udp_wait_native_ok
%% How gen_udp waits on Nera: every pending receive is one registered wait in
%% the runtime's readiness thread, a wait of a killed non-owner is removed
%% without touching the owner's wait or socket, and a datagram sent after a
%% receive has completed with timeout is received by the next receive. The Rust
%% tests in udp_ready.rs show a wait whose deadline has passed ending with
%% timeout rather than ready; the window between a wait becoming ready and
%% the retry that follows it is not observed by any test. The wait count
%% is a Nera runtime call, so this module is not run on BEAM.
-module(udp_wait_native).
-export([test/0]).

test() ->
    ok = cancelled_non_owner(),
    ok = late_datagram_stays_queued(),
    io:format("udp_wait_native_ok~n").

cancelled_non_owner() ->
    Base = nera_udp:waiting(),
    {ok, S} = gen_udp:open(0, [binary, {ip, {127, 0, 0, 1}}, {active, false}]),
    {ok, {_, Port}} = inet:sockname(S),
    Parent = self(),
    Owner = spawn(fun() ->
        Parent ! {up, self()},
        Parent ! {result, self(), gen_udp:recv(S, 0, infinity)}
    end),
    ok = gen_udp:controlling_process(S, Owner),
    receive {up, Owner} -> ok after 2000 -> exit(owner_not_started) end,
    ok = await_waiting(Base + 1),
    Foreign = spawn(fun() -> gen_udp:recv(S, 0, infinity) end),
    ok = await_waiting(Base + 2),
    exit(Foreign, kill),
    ok = await_waiting(Base + 1),
    {ok, Sender} = gen_udp:open(0, [binary, {ip, {127, 0, 0, 1}}]),
    ok = gen_udp:send(Sender, {127, 0, 0, 1}, Port, <<"ping">>),
    receive
        {result, Owner, {ok, {{127, 0, 0, 1}, _, <<"ping">>}}} -> ok;
        {result, Owner, Other} -> exit({owner_got, Other})
    after 2000 -> exit(owner_not_served) end,
    ok = await_waiting(Base),
    ok = gen_udp:close(Sender),
    ok.

late_datagram_stays_queued() ->
    {ok, S} = gen_udp:open(0, [binary, {ip, {127, 0, 0, 1}}, {active, false}]),
    {ok, {_, Port}} = inet:sockname(S),
    {error, timeout} = gen_udp:recv(S, 0, 30),
    {ok, Sender} = gen_udp:open(0, [binary, {ip, {127, 0, 0, 1}}]),
    ok = gen_udp:send(Sender, {127, 0, 0, 1}, Port, <<"late">>),
    {ok, {{127, 0, 0, 1}, _, <<"late">>}} = gen_udp:recv(S, 0, 2000),
    ok = gen_udp:close(Sender),
    ok = gen_udp:close(S),
    ok.

await_waiting(Count) -> await_waiting(Count, 400).

await_waiting(Count, 0) -> exit({waiting, Count, nera_udp:waiting()});
await_waiting(Count, Left) ->
    case nera_udp:waiting() of
        Count -> ok;
        _ -> receive after 5 -> await_waiting(Count, Left - 1) end
    end.

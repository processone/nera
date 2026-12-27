%% EXPECT: tcp_active_n_handoff_ok
-module(tcp_active_n_handoff).
-export([test/0]).

%% {active, N} across owners and receivers: one notice per list entry, counted
%% data following controlling_process/2 in wire order, and a passive receive
%% that is already waiting when a count is demoted. The expected values were
%% read from BEAM (OTP 29). The counter rules are in tcp_active_n.

test() ->
    ok = with_pair(fun one_notice_per_list_entry/2),
    ok = with_pair(fun counted_data_follows_a_new_owner/2),
    ok = with_pair(fun counted_data_survives_the_previous_owner_exiting/2),
    ok = with_pair(fun other_process_prefix_keeps_wire_order/2),
    ok = with_pair(fun waiting_receive_takes_the_first_line_after_demotion/2),
    ok = with_pair(fun waiting_receive_takes_a_later_line_after_demotion/2),
    ok = with_pair(fun waiting_receive_takes_a_line_started_before_demotion/2),
    io:format("tcp_active_n_handoff_ok~n").

with_pair(Fun) ->
    {ok, L} = gen_tcp:listen(0, [{ip, {127,0,0,1}}, {active, false}, binary, {packet, line}]),
    {ok, Port} = inet:port(L),
    {ok, C} = gen_tcp:connect({127,0,0,1}, Port, [{active, false}, binary, {packet, line}]),
    {ok, S} = gen_tcp:accept(L),
    ok = gen_tcp:close(L),
    Fun(S, C),
    gen_tcp:close(S),
    gen_tcp:close(C),
    drain().

drain() ->
    receive _ -> drain() after 100 -> ok end.

active(S) ->
    {ok, [{active, A}]} = inet:getopts(S, [active]),
    A.

msgs() ->
    receive M -> [M | msgs()] after 150 -> [] end.

%% Each entry that runs a count out sends its own notice (OTP 29).
one_notice_per_list_entry(S, _C) ->
    ok = inet:setopts(S, [{active, 0}, {active, 0}]),
    [{tcp_passive, S}, {tcp_passive, S}] = msgs(),
    false = active(S),
    ok.

%% Counted data and the notice follow controlling_process/2 while the count
%% is still running; the previous owner receives nothing more.
counted_data_follows_a_new_owner(S, C) ->
    Owner = self(),
    New = spawn_link(fun() -> forward(Owner) end),
    ok = inet:setopts(S, [{active, 2}]),
    ok = gen_tcp:controlling_process(S, New),
    ok = gen_tcp:send(C, <<"1\n2\n3\n">>),
    [{tcp, S, <<"1\n">>}, {tcp, S, <<"2\n">>}, {tcp_passive, S}] = forwarded(),
    [] = msgs(),
    unlink(New),
    exit(New, kill),
    ok.

forward(To) ->
    receive M -> To ! {forwarded, M}, forward(To) end.

forwarded() ->
    receive {forwarded, M} -> [M | forwarded()] after 300 -> [] end.

%% The process that set the count hands the socket back and exits; the count
%% keeps delivering to the new owner.
counted_data_survives_the_previous_owner_exiting(S, C) ->
    Owner = self(),
    Old = spawn(fun() ->
        receive go -> ok end,
        ok = inet:setopts(S, [{active, 2}]),
        ok = gen_tcp:controlling_process(S, Owner),
        Owner ! handed_back
    end),
    ok = gen_tcp:controlling_process(S, Old),
    Old ! go,
    receive handed_back -> ok after 2000 -> erlang:error(handback_timeout) end,
    ok = gen_tcp:send(C, <<"1\n2\n3\n">>),
    [{tcp, S, <<"1\n">>}, {tcp, S, <<"2\n">>}, {tcp_passive, S}] = msgs(),
    ok.

%% Readiness is queued for the owner while it is busy; a process that is not
%% the owner then tops up the count, which reads "a" for the owner, and the
%% peer sends "b". The owner takes its inbox in order: "a" before "b", though
%% the read for "b" is the one queued first.
%% Whether the scheduler lets the owner take its inbox during the busy wait
%% decides if the queued read is still queued when the top-up publishes; the
%% case did not fail on the earlier build that wrote counted data straight to
%% the mailbox, so it guards the order without proving that interleaving.
other_process_prefix_keeps_wire_order(S, C) ->
    Owner = self(),
    ok = inet:setopts(S, [{active, 5}]),
    spawn(fun() ->
        timer:sleep(100),
        Owner ! {set, inet:setopts(S, [{active, 2}])},
        timer:sleep(50),
        ok = gen_tcp:send(C, <<"b\n">>)
    end),
    ok = gen_tcp:send(C, <<"a\n">>),
    busy(500),
    receive {set, ok} -> ok after 2000 -> erlang:error(setopts_timeout) end,
    [{tcp, S, <<"a\n">>}, {tcp, S, <<"b\n">>}] = msgs(),
    5 = active(S),
    ok.

%% Runs without receiving, so nothing the socket queues for this process is
%% taken from its inbox meanwhile.
busy(Ms) ->
    End = erlang:monotonic_time(millisecond) + Ms,
    busy_until(End).

busy_until(End) ->
    case erlang:monotonic_time(millisecond) < End of
        true -> busy_until(End);
        false -> ok
    end.

%% A passive receive already waiting when the count is demoted gets the first
%% line the peer sends afterwards; no message goes to the owner.
waiting_receive_takes_the_first_line_after_demotion(S, C) ->
    ok = inet:setopts(S, [{active, 1}]),
    ok = inet:setopts(S, [{active, -1}]),
    [{tcp_passive, S}] = msgs(),
    Waiter = start_receive(S),
    timer:sleep(100),
    ok = gen_tcp:send(C, <<"x\ny\n">>),
    {ok, <<"x\n">>} = receive_result(Waiter),
    {ok, <<"y\n">>} = gen_tcp:recv(S, 0, 2000),
    [] = msgs(),
    ok.

%% As above after a count already delivered one line, so a reader continued.
waiting_receive_takes_a_later_line_after_demotion(S, C) ->
    ok = inet:setopts(S, [{active, 2}]),
    ok = gen_tcp:send(C, <<"a\n">>),
    [{tcp, S, <<"a\n">>}] = msgs(),
    ok = inet:setopts(S, [{active, -1}]),
    [{tcp_passive, S}] = msgs(),
    Waiter = start_receive(S),
    timer:sleep(100),
    ok = gen_tcp:send(C, <<"b\nc\n">>),
    {ok, <<"b\n">>} = receive_result(Waiter),
    {ok, <<"c\n">>} = gen_tcp:recv(S, 0, 2000),
    [] = msgs(),
    ok.

%% A line already begun when the count is demoted stays whole for the passive
%% receive that is waiting for it.
waiting_receive_takes_a_line_started_before_demotion(S, C) ->
    ok = inet:setopts(S, [{active, 2}]),
    ok = gen_tcp:send(C, <<"a\n">>),
    [{tcp, S, <<"a\n">>}] = msgs(),
    ok = gen_tcp:send(C, <<"b">>),
    timer:sleep(100),
    ok = inet:setopts(S, [{active, -1}]),
    [{tcp_passive, S}] = msgs(),
    Waiter = start_receive(S),
    timer:sleep(100),
    ok = gen_tcp:send(C, <<"c\n">>),
    {ok, <<"bc\n">>} = receive_result(Waiter),
    [] = msgs(),
    ok.

%% The receiving process is not the owner, which keeps the owner's mailbox
%% for what the socket sends it.
start_receive(S) ->
    Owner = self(),
    spawn(fun() -> Owner ! {received, self(), gen_tcp:recv(S, 0, 3000)} end).

receive_result(Pid) ->
    receive {received, Pid, R} -> R after 4000 -> erlang:error(receive_timeout) end.

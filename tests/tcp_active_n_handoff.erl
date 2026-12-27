%% EXPECT: tcp_active_n_handoff_ok
-module(tcp_active_n_handoff).
-export([test/0]).

%% {active, N} across owners and receivers: one notice per list entry, counted
%% data following controlling_process/2 in wire order, and a passive receive
%% that starts right after a count is demoted. The expected values were
%% read from BEAM (OTP 29). The counter rules are in tcp_active_n.

test() ->
    ok = with_pair(fun one_notice_per_list_entry/2),
    ok = with_pair(fun counted_data_follows_a_new_owner/2),
    ok = with_pair(fun counted_data_survives_the_previous_owner_exiting/2),
    ok = with_pair(fun counted_data_from_a_non_owner_top_up_keeps_wire_order/2),
    ok = with_pair(fun top_up_while_a_send_is_parked/2),
    ok = with_pair(fun waiting_receive_takes_the_first_line_after_demotion/2),
    ok = with_pair(fun waiting_receive_takes_a_later_line_after_demotion/2),
    ok = with_pair(fun waiting_receive_takes_a_line_started_before_demotion/2),
    ok = with_pair(fun a_running_count_reads_bytes_returned_by_a_packet_change/2),
    ok = with_pair(fun a_timed_receive_after_a_count_keeps_its_own_deadline/2),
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

%% A process that is not the owner tops up the count; the peer's lines still
%% reach the owner in the order the peer sent them, and the count keeps its
%% total. This checks ordinary delivery order over loopback. The routing itself
%% (the worker queues counted data behind earlier inbox mail) is pinned by the
%% unit test counted_worker_delivery_queues_behind_an_earlier_inbox_message in
%% crates/nera-runtime/src/process.rs.
counted_data_from_a_non_owner_top_up_keeps_wire_order(S, C) ->
    Owner = self(),
    ok = inet:setopts(S, [{active, 5}]),
    spawn(fun() ->
        timer:sleep(100),
        Owner ! {set, inet:setopts(S, [{active, 2}])},
        timer:sleep(50),
        ok = gen_tcp:send(C, <<"b\n">>)
    end),
    ok = gen_tcp:send(C, <<"a\n">>),
    receive {set, ok} -> ok after 2000 -> erlang:error(setopts_timeout) end,
    [{tcp, S, <<"a\n">>}, {tcp, S, <<"b\n">>}] = msgs(),
    5 = active(S),
    ok.

%% A send is parked by backpressure while the count is topped up. The owner
%% gets the line the peer sends before the peer drains any output; then the
%% send completes and the count goes on reading.
top_up_while_a_send_is_parked(S, C) ->
    Owner = self(),
    Big = binary:copy(<<"0123456789abcdef\n">>, 1024 * 1024),
    ok = inet:setopts(C, [{packet, raw}]),
    ok = inet:setopts(S, [{active, 1}]),
    spawn(fun() -> Owner ! {sent, gen_tcp:send(S, Big)} end),
    timer:sleep(300),
    ok = inet:setopts(S, [{active, 2}]),
    ok = gen_tcp:send(C, <<"x\n">>),
    receive {tcp, S, <<"x\n">>} -> ok after 2000 -> erlang:error(owner_got_no_line_before_drain) end,
    {ok, Got} = gen_tcp:recv(C, 0, 2000),
    ok = read_all(C, byte_size(Big) - byte_size(Got)),
    receive {sent, ok} -> ok after 5000 -> erlang:error(send_never_finished) end,
    ok = gen_tcp:send(C, <<"y\nz\n">>),
    [{tcp, S, <<"y\n">>}, {tcp, S, <<"z\n">>}, {tcp_passive, S}] = msgs(),
    ok.

read_all(_C, 0) -> ok;
read_all(C, Left) ->
    {ok, Bytes} = gen_tcp:recv(C, 0, 5000),
    read_all(C, Left - byte_size(Bytes)).

%% A passive receive started after the count is demoted, before the peer sends
%% more, gets the first line the peer sends afterwards; no message goes to the owner.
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

%% A partial line is held for the line framing. Switching to raw packets with
%% the count still running hands it over with no further bytes from the peer
%% (OTP 29 sends it at once; the second message then runs the count out).
a_running_count_reads_bytes_returned_by_a_packet_change(S, C) ->
    ok = inet:setopts(S, [{active, 2}]),
    ok = gen_tcp:send(C, <<"b">>),
    timer:sleep(100),
    ok = inet:setopts(S, [{packet, raw}]),
    [{tcp, S, <<"b">>}] = msgs(),
    ok = gen_tcp:send(C, <<"x">>),
    [{tcp, S, <<"x">>}, {tcp_passive, S}] = msgs(),
    ok.

%% A count ran for a while and was demoted. A timed receive that follows ends at
%% its own deadline, neither early nor late, and the next receive still gets its
%% line. This observes the finite deadline only: each timed receive sets and
%% clears the socket's timeout itself, so a timeout a counted reader left behind
%% is hidden here. That leak is observed by replaces_other_modes in
%% tcp_active_n, whose one-shot read follows a count with no receive between.
a_timed_receive_after_a_count_keeps_its_own_deadline(S, C) ->
    ok = inet:setopts(S, [{active, 2}]),
    ok = gen_tcp:send(C, <<"1\n">>),
    [{tcp, S, <<"1\n">>}] = msgs(),
    ok = inet:setopts(S, [{active, false}]),
    Start = erlang:monotonic_time(millisecond),
    {error, timeout} = gen_tcp:recv(S, 0, 600),
    Elapsed = erlang:monotonic_time(millisecond) - Start,
    true = Elapsed >= 550 andalso Elapsed < 1200,
    ok = gen_tcp:send(C, <<"2\n">>),
    {ok, <<"2\n">>} = gen_tcp:recv(S, 0, 1000),
    %% A one-shot read that waits is still answered after the receives above.
    ok = inet:setopts(S, [{active, once}]),
    [] = msgs(),
    ok = gen_tcp:send(C, <<"3\n">>),
    [{tcp, S, <<"3\n">>}] = msgs(),
    ok.

%% The receiving process is not the owner, which keeps the owner's mailbox
%% for what the socket sends it.
start_receive(S) ->
    Owner = self(),
    spawn(fun() -> Owner ! {received, self(), gen_tcp:recv(S, 0, 3000)} end).

receive_result(Pid) ->
    receive {received, Pid, R} -> R after 4000 -> erlang:error(receive_timeout) end.

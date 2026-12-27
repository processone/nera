%% EXPECT: tcp_active_n_ok
-module(tcp_active_n).
-export([test/0]).

%% {active, N}: the socket delivers up to N messages, then {tcp_passive, S},
%% and is passive. N is added to a running count, and the count is bounded to
%% -32768..32767. The expected values were read from BEAM (OTP 27).

test() ->
    ok = with_pair(fun delivers_n_then_passive/2),
    ok = with_pair(fun pending_data_exhausts_count_at_once/2),
    ok = with_pair(fun counts_add_and_bound/2),
    ok = with_pair(fun zero_and_negative_sums_go_passive/2),
    ok = with_pair(fun replaces_other_modes/2),
    ok = with_pair(fun peer_close_still_reported/2),
    ok = with_pair(fun final_credit_then_peer_close/2),
    ok = with_pair(fun option_lists_apply_in_order_and_validate_first/2),
    ok = with_raw_pair(fun raw_counts_with_acknowledgements/2),
    ok = with_pair(fun setopts_from_another_process_reaches_the_owner/2),
    ok = with_pair(fun concurrent_top_ups_all_count/2),
    ok = with_pair(fun demotion_keeps_next_line_for_passive_reads/2),
    ok = with_pair(fun lists_apply_last_to_first/2),
    io:format("tcp_active_n_ok~n").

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

with_raw_pair(Fun) ->
    {ok, L} = gen_tcp:listen(0, [{ip, {127,0,0,1}}, {active, false}, binary]),
    {ok, Port} = inet:port(L),
    {ok, C} = gen_tcp:connect({127,0,0,1}, Port, [{active, false}, binary]),
    {ok, S} = gen_tcp:accept(L),
    ok = gen_tcp:close(L),
    Fun(S, C),
    gen_tcp:close(S),
    gen_tcp:close(C),
    drain().

%% A reader still blocked on a closed socket may report it after the case
%% ends; the next case must not see that message.
drain() ->
    receive _ -> drain() after 100 -> ok end.

active(S) ->
    {ok, [{active, A}]} = inet:getopts(S, [active]),
    A.

%% The kinds of the messages that arrive within a short wait, in order.
kinds() ->
    receive M -> [element(1, M) | kinds()] after 100 -> [] end.

%% Count set before the data comes: the reactor delivers it.
delivers_n_then_passive(S, C) ->
    ok = inet:setopts(S, [{active, 3}]),
    3 = active(S),
    ok = gen_tcp:send(C, <<"1\n2\n3\n4\n5\n">>),
    [{tcp, S, <<"1\n">>}, {tcp, S, <<"2\n">>}, {tcp, S, <<"3\n">>}, {tcp_passive, S}] = msgs(),
    false = active(S),
    %% The lines past the count stay in the socket for a passive read.
    {ok, <<"4\n">>} = gen_tcp:recv(S, 0, 2000),
    ok.

msgs() ->
    receive M -> [M | msgs()] after 150 -> [] end.

%% Data already waiting when the count is set.
pending_data_exhausts_count_at_once(S, C) ->
    ok = gen_tcp:send(C, <<"a\nb\nc\n">>),
    timer:sleep(100),
    ok = inet:setopts(S, [{active, 2}]),
    [{tcp, S, <<"a\n">>}, {tcp, S, <<"b\n">>}, {tcp_passive, S}] = msgs(),
    false = active(S),
    {ok, <<"c\n">>} = gen_tcp:recv(S, 0, 2000),
    ok.

counts_add_and_bound(S, C) ->
    ok = inet:setopts(S, [{active, 3}]),
    ok = inet:setopts(S, [{active, 2}]),
    5 = active(S),
    ok = inet:setopts(S, [{active, -1}]),
    4 = active(S),
    ok = inet:setopts(S, [{active, 0}]),
    4 = active(S),
    [] = kinds(),
    %% One message is charged against the running count.
    ok = gen_tcp:send(C, <<"x\n">>),
    [tcp] = kinds(),
    3 = active(S),
    ok = inet:setopts(S, [{active, 32764}]),
    32767 = active(S),
    {error, einval} = inet:setopts(S, [{active, 1}]),
    32767 = active(S),
    {error, einval} = inet:setopts(S, [{active, 32768}]),
    {error, einval} = inet:setopts(S, [{active, -32769}]),
    32767 = active(S),
    ok = inet:setopts(S, [{active, -32768}]),
    false = active(S),
    [tcp_passive] = kinds(),
    ok.

zero_and_negative_sums_go_passive(S, _C) ->
    ok = inet:setopts(S, [{active, 0}]),
    false = active(S),
    [tcp_passive] = kinds(),
    ok = inet:setopts(S, [{active, -1}]),
    false = active(S),
    [tcp_passive] = kinds(),
    ok = inet:setopts(S, [{active, 4}]),
    ok = inet:setopts(S, [{active, -5}]),
    false = active(S),
    [tcp_passive] = kinds(),
    ok = inet:setopts(S, [{active, 3}]),
    ok = inet:setopts(S, [{active, -3}]),
    false = active(S),
    [tcp_passive] = kinds(),
    ok.

%% true and once start the count from zero; a count is replaced by them.
replaces_other_modes(S, C) ->
    ok = inet:setopts(S, [{active, true}]),
    ok = inet:setopts(S, [{active, 5}]),
    5 = active(S),
    ok = inet:setopts(S, [{active, once}]),
    once = active(S),
    ok = inet:setopts(S, [{active, 2}]),
    2 = active(S),
    ok = inet:setopts(S, [{active, true}]),
    true = active(S),
    %% One line only: the fallback reads one packet per activation in `true`.
    ok = gen_tcp:send(C, <<"p\n">>),
    [tcp] = kinds(),
    true = active(S),
    ok = inet:setopts(S, [{active, 2}]),
    ok = inet:setopts(S, [{active, false}]),
    false = active(S),
    ok.

peer_close_still_reported(S, C) ->
    ok = inet:setopts(S, [{active, 2}]),
    ok = gen_tcp:send(C, <<"only\n">>),
    ok = gen_tcp:close(C),
    [{tcp, S, <<"only\n">>}, {tcp_closed, S}] = msgs(),
    ok.

%% The last credit is spent on the data; the socket then is passive, so the
%% close is not announced and a passive receive reports it.
final_credit_then_peer_close(S, C) ->
    ok = inet:setopts(S, [{active, 1}]),
    ok = gen_tcp:send(C, <<"only\n">>),
    ok = gen_tcp:close(C),
    [{tcp, S, <<"only\n">>}, {tcp_passive, S}] = msgs(),
    {error, closed} = gen_tcp:recv(S, 0, 500),
    ok.

%% As in OTP, options apply one after another, and a bad count rejects the
%% whole call before any other option changes.
option_lists_apply_in_order_and_validate_first(S, _C) ->
    ok = inet:setopts(S, [{active, 2}, {active, 3}]),
    5 = active(S),
    {error, einval} = inet:setopts(S, [{active, 1 bsl 80}]),
    5 = active(S),
    {ok, [{nodelay, Before}]} = inet:getopts(S, [nodelay]),
    {error, einval} = inet:setopts(S, [{nodelay, not Before}, {active, 100000}]),
    {ok, [{nodelay, Before}]} = inet:getopts(S, [nodelay]),
    %% BEAM applies a list last to first: [{active, 4}, {active, true}] sets
    %% true and then adds 4 to zero; [{active, true}, {active, 3}] sets 3 and
    %% then true replaces it (OTP 27 and 29).
    ok = inet:setopts(S, [{active, false}]),
    ok = inet:setopts(S, [{active, 4}, {active, true}]),
    4 = active(S),
    ok = inet:setopts(S, [{active, false}]),
    ok = inet:setopts(S, [{active, true}, {active, 3}]),
    true = active(S),
    ok = inet:setopts(S, [{active, false}]),
    ok = inet:setopts(S, [{active, 2}, {active, -1}, {active, 5}]),
    6 = active(S),
    ok.

%% Raw framing: each byte arrives alone because the peer waits for the
%% server's acknowledgement, so every message is one credit.
raw_counts_with_acknowledgements(S, C) ->
    ok = inet:setopts(S, [{active, 2}]),
    ok = gen_tcp:send(C, <<"a">>),
    [{tcp, S, <<"a">>}] = msgs_within(),
    ok = gen_tcp:send(C, <<"b">>),
    [{tcp, S, <<"b">>}, {tcp_passive, S}] = msgs_within(),
    false = active(S),
    ok = gen_tcp:send(C, <<"c">>),
    [] = msgs_within(),
    {ok, <<"c">>} = gen_tcp:recv(S, 1, 2000),
    %% A top-up after the count ran out starts a fresh count.
    ok = inet:setopts(S, [{active, 1}]),
    ok = gen_tcp:send(C, <<"d">>),
    [{tcp, S, <<"d">>}, {tcp_passive, S}] = msgs_within(),
    %% A top-up while a read is outstanding adds to it.
    ok = inet:setopts(S, [{active, 1}]),
    ok = inet:setopts(S, [{active, 1}]),
    ok = gen_tcp:send(C, <<"e">>),
    [{tcp, S, <<"e">>}] = msgs_within(),
    1 = active(S),
    ok = gen_tcp:send(C, <<"f">>),
    [{tcp, S, <<"f">>}, {tcp_passive, S}] = msgs_within(),
    ok = gen_tcp:send(C, <<"g">>),
    {ok, <<"g">>} = gen_tcp:recv(S, 1, 2000),
    ok.

msgs_within() -> msgs().

%% A process that is not the owner changes the count: data and the
%% tcp_passive notice go to the owner, nothing to the caller.
setopts_from_another_process_reaches_the_owner(S, C) ->
    Owner = self(),
    %% The helper must leave a normal exit only after finding its own mailbox
    %% empty, so a duplicate delivery to it fails the case.
    Call = fun(Opts) ->
        {Helper, Ref} = spawn_monitor(fun() ->
            Owner ! {helper_result, self(), inet:setopts(S, Opts)},
            [] = kinds()
        end),
        R = receive {helper_result, Helper, Result} -> Result after 2000 -> erlang:error(helper_timeout) end,
        receive {'DOWN', Ref, process, Helper, normal} -> ok
        after 2000 -> erlang:error(helper_did_not_exit_normally)
        end,
        R
    end,
    ok = Call([{active, 2}]),
    ok = gen_tcp:send(C, <<"one\n">>),
    [{tcp, S, <<"one\n">>}] = msgs(),
    ok = Call([{active, -1}]),
    [{tcp_passive, S}] = msgs(),
    ok = gen_tcp:send(C, <<"two\n">>),
    ok = Call([{active, 1}]),
    [{tcp, S, <<"two\n">>}, {tcp_passive, S}] = msgs(),
    ok.

%% Many processes add credits at once; none may be lost.
concurrent_top_ups_all_count(S, _C) ->
    Owner = self(),
    Pids = [spawn(fun() -> ok = inet:setopts(S, [{active, 1}]), Owner ! {done, self()} end)
            || _ <- lists:seq(1, 100)],
    [receive {done, P} -> ok after 5000 -> erlang:error(top_up_timeout) end || P <- Pids],
    100 = active(S),
    ok.

%% A count demoted while a further read is pending: the next line belongs to
%% passive reads, and tcp_passive is the only message.
demotion_keeps_next_line_for_passive_reads(S, C) ->
    ok = inet:setopts(S, [{active, 3}]),
    ok = gen_tcp:send(C, <<"a\n">>),
    [{tcp, S, <<"a\n">>}] = msgs(),
    ok = inet:setopts(S, [{active, -2}]),
    [{tcp_passive, S}] = msgs(),
    false = active(S),
    ok = gen_tcp:send(C, <<"b\n">>),
    %% The blocked read of the old count, where one exists, takes the line
    %% before the passive receive asks for it.
    timer:sleep(300),
    {ok, <<"b\n">>} = gen_tcp:recv(S, 0, 2000),
    [] = msgs(),
    ok.

%% Lists with a count apply last to first (BEAM, OTP 27 and 29), and keep the
%% notice of a step that went passive on the way.
lists_apply_last_to_first(S, _C) ->
    ok = inet:setopts(S, [{active, 2}, {active, -2}]),
    2 = active(S),
    [{tcp_passive, S}] = msgs(),
    ok = inet:setopts(S, [{active, false}]),
    [] = msgs(),
    {error, einval} = inet:setopts(S, [{active, true}, {active, 100000}]),
    false = active(S),
    {error, einval} = inet:setopts(S, [{active, 1 bsl 80}]),
    ok = inet:setopts(S, [{active, 5}]),
    {error, einval} = inet:setopts(S, [{active, 1 bsl 80}]),
    5 = active(S),
    ok.

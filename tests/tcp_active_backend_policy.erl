%% SKIP: standalone fixture with one entry point per TCP backend
%% NERA-622: characterize active delivery differences rather than silently
%% normalizing owner routing or oversized lines during the refactor.
-module(tcp_active_backend_policy).
-export([test/0, mio/0, winsock/0, fallback/0]).

test() -> erlang:error(select_backend_entry_point).

mio() ->
    %% A retained line longer than one read chunk is not complete after the first
    %% chunk, so the inline read leaves it to the registered owner.
    ok = with_pair(fun(S, C) -> ready_recipient(S, C, previous_owner, long_line()) end),
    %% Two lines wait; the owner arms a count of one and then once in one turn.
    %% The count's line and notice are queued first, so the one-shot line, which
    %% answers the same process, must not overtake them (OTP 29 order).
    ok = with_pair(fun inline_once_follows_a_count_in_order/2),
    ok = with_pair(fun inline_once_is_visible_to_an_immediate_receive/2),
    ok = with_pair(fun inline_once_follows_notices_of_its_own_option_list/2),
    ok = with_pair(fun a_former_owner_reads_once_behind_its_own_counted_messages/2),
    check(caller, previous_owner, whole_line, mio).
winsock() -> check(previous_owner, caller, retained_error, winsock).
fallback() -> check(previous_owner, previous_owner, prefix, fallback).

check(ReadyRecipient, WaitingRecipient, LongLine, Backend) ->
    ok = with_pair(fun(S, C) -> ready_recipient(S, C, ReadyRecipient) end),
    ok = with_pair(fun(S, C) -> waiting_recipient(S, C, WaitingRecipient) end),
    ok = with_pair(fun(S, C) -> active_limit(S, C, LongLine) end),
    io:format("tcp_active_backend_policy_ok ~w ~w ~w ~w~n",
              [Backend, ReadyRecipient, WaitingRecipient, LongLine]).

inline_once_follows_a_count_in_order(Socket, Peer) ->
    ok = gen_tcp:send(Peer, <<"a\nb\n">>),
    timer:sleep(100),
    ok = inet:setopts(Socket, [{active, 1}]),
    ok = inet:setopts(Socket, [{active, once}]),
    Expected = [{tcp, Socket, <<"a\n">>}, {tcp_passive, Socket}, {tcp, Socket, <<"b\n">>}],
    Expected = collect(),
    ok.

%% The line is read inside setopts and written to the owner's mailbox before it
%% returns, so a receive with a zero timeout finds it, as on main.
inline_once_is_visible_to_an_immediate_receive(Socket, Peer) ->
    ok = gen_tcp:send(Peer, <<"r\n">>),
    timer:sleep(100),
    ok = inet:setopts(Socket, [{active, once}]),
    receive {tcp, Socket, <<"r\n">>} -> ok after 0 -> erlang:error(inline_line_not_visible) end.

%% One option list queues a notice and a one-shot read; the line stays
%% unread by the earlier mode, so the notice must not be overtaken.
inline_once_follows_notices_of_its_own_option_list(Socket, Peer) ->
    ok = gen_tcp:send(Peer, <<"m\n">>),
    {error, timeout} = gen_tcp:recv(Socket, 3, 200),
    ok = inet:setopts(Socket, [{active, once}, {active, 0}]),
    [{tcp_passive, Socket}, {tcp, Socket, <<"m\n">>}] = collect(),
    ok.

%% The caller arms a count that queues a line and tcp_passive for itself,
%% hands the socket to another process and then asks for one more packet while
%% not the owner: all three messages must be there for an immediate receive.
a_former_owner_reads_once_behind_its_own_counted_messages(Socket, Peer) ->
    ok = gen_tcp:send(Peer, <<"a\nb\n">>),
    timer:sleep(100),
    ok = inet:setopts(Socket, [{active, 1}]),
    Holder = spawn_link(fun() -> receive stop -> ok end end),
    ok = gen_tcp:controlling_process(Socket, Holder),
    ok = inet:setopts(Socket, [{active, once}]),
    %% Each receive takes the oldest message, so the order itself is checked.
    First = receive A -> A after 0 -> none end,
    Second = receive B -> B after 0 -> none end,
    Third = receive C -> C after 0 -> none end,
    [{tcp, Socket, <<"a\n">>}, {tcp_passive, Socket}, {tcp, Socket, <<"b\n">>}] = [First, Second, Third],
    Holder ! stop,
    ok.

collect() ->
    receive M -> [M | collect()] after 200 -> [] end.

long_line() -> <<(binary:copy(<<"x">>, 5000))/binary, "\n">>.

ready_recipient(Socket, Peer, Expected) ->
    ready_recipient(Socket, Peer, Expected, <<"ready\r\n">>).

ready_recipient(Socket, Peer, Expected, Line) ->
    Owner = forwarding_owner(Socket),
    ok = gen_tcp:controlling_process(Socket, Owner),
    ok = gen_tcp:send(Peer, Line),
    %% An exact read that cannot complete leaves the whole line in the
    %% runtime buffer. Activation can now take its ready path without a sleep.
    {error, timeout} = gen_tcp:recv(Socket, byte_size(Line) + 1, 200),
    ok = inet:setopts(Socket, [{active, once}]),
    Expected = recipient(Socket, Owner, Line),
    ok = gen_tcp:controlling_process(Socket, self()),
    Owner ! stop,
    ok.

waiting_recipient(Socket, Peer, Expected) ->
    Owner = forwarding_owner(Socket),
    Line = <<"after transfer\n">>,
    ok = gen_tcp:controlling_process(Socket, Owner),
    ok = inet:setopts(Socket, [{active, once}]),
    ok = gen_tcp:controlling_process(Socket, self()),
    ok = gen_tcp:send(Peer, Line),
    Expected = recipient(Socket, Owner, Line),
    Owner ! stop,
    ok.

forwarding_owner(Socket) ->
    Parent = self(),
    spawn_link(fun() ->
        receive
            {tcp, Socket, Line} ->
                Parent ! {owner_received, self(), Line},
                receive stop -> ok end;
            stop -> ok
        end
    end).

recipient(Socket, Owner, Line) ->
    receive
        {tcp, Socket, Line} -> caller;
        {owner_received, Owner, Line} -> previous_owner;
        Message -> erlang:error({unexpected_active_message, Message})
    after 2000 -> erlang:error(active_message_missing)
    end.

active_limit(Socket, Peer, Expected) ->
    Prefix = binary:copy(<<"x">>, 300000),
    Line = <<Prefix/binary, "\n">>,
    ok = inet:setopts(Socket, [{active, once}]),
    ok = gen_tcp:send(Peer, Line),
    case Expected of
        whole_line ->
            receive
                {tcp, Socket, Line} -> ok
            after 5000 -> erlang:error(whole_line_missing)
            end;
        retained_error ->
            receive
                {tcp_error, Socket, Reason} when is_binary(Reason) -> ok
            after 5000 -> erlang:error(binary_line_error_missing)
            end,
            {ok, Line} = gen_tcp:recv(Socket, byte_size(Line), 2000),
            ok;
        prefix ->
            receive
                {tcp, Socket, Prefix} -> ok
            after 5000 -> erlang:error(line_prefix_missing)
            end,
            {ok, <<"\n">>} = gen_tcp:recv(Socket, 0, 2000),
            ok
    end.

with_pair(Fun) ->
    {ok, Listener} = gen_tcp:listen(0, [{ip, {127,0,0,1}}, binary, {active, false}, {packet, line}]),
    {ok, Port} = inet:port(Listener),
    {ok, Peer} = gen_tcp:connect({127,0,0,1}, Port, [binary, {active, false}]),
    {ok, Socket} = gen_tcp:accept(Listener),
    ok = gen_tcp:close(Listener),
    try
        Fun(Socket, Peer)
    after
        gen_tcp:close(Peer),
        gen_tcp:close(Socket)
    end.

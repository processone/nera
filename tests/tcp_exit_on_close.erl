%% EXPECT: tcp_exit_on_close_ok
-module(tcp_exit_on_close).
-export([test/0]).

%% Intent: gen_tcp honours {exit_on_close, Bool} as OTP does. With the default,
%% true, a read that sees the peer's end closes the socket: a later send fails
%% and the peer reads the end of the stream. With false the socket stays open
%% for writing. A passive close leaves the socket unconnected, as OTP's driver
%% keeps the port without its descriptor: a later receive is enotconn, and
%% setopts and getopts work on the options the driver keeps. Every expected
%% value is what BEAM answers to the same steps: OTP 29.1, and 29.0.5 for the
%% unconnected socket; OTP 29.1.3 for unconnected_answers.

test() ->
    ok = with_pair([], [], fun passive_default_closes/2),
    ok = with_pair([], [], fun active_default_closes/2),
    ok = with_pair([], [], fun counted_default_closes/2),
    ok = with_pair([], [], fun line_and_exact_reads_close/2),
    ok = with_pair([], [], fun passive_close_leaves_unconnected/2),
    ok = with_pair([], [], fun unconnected_answers/2),
    ok = with_pair([], [], fun activation_ends_unconnected/2),
    ok = with_pair([], [], fun activation_without_exit_on_close_keeps_unconnected/2),
    ok = with_pair([], [], fun unconnected_follows_its_owner/2),
    ok = with_pair([], [], fun close_ends_unconnected/2),
    ok = with_pair([], [], fun setopts_false_keeps_passive_open/2),
    ok = with_pair([], [], fun setopts_false_keeps_active_open/2),
    ok = with_pair([{exit_on_close, false}], [], fun accepted_socket_inherits/2),
    ok = with_pair([], [{exit_on_close, false}], fun connect_option_applies/2),
    ok = bad_values(),
    io:format("tcp_exit_on_close_ok~n").

%% S is the accepted socket under test; P is the peer, which keeps its own
%% socket open after its end so it can still read what S sends.
with_pair(ListenOpts, ConnectOpts, Fun) ->
    {ok, L} = gen_tcp:listen(0, [{ip, {127,0,0,1}}, binary, {active, false} | ListenOpts]),
    {ok, Port} = inet:port(L),
    {ok, C} = gen_tcp:connect({127,0,0,1}, Port, [binary, {active, false} | ConnectOpts]),
    {ok, A} = gen_tcp:accept(L),
    ok = gen_tcp:close(L),
    {S, P} = case ConnectOpts of
                 [] -> ok = inet:setopts(C, [{exit_on_close, false}]), {A, C};
                 _ -> ok = inet:setopts(A, [{exit_on_close, false}]), {C, A}
             end,
    Fun(S, P),
    gen_tcp:close(S),
    gen_tcp:close(P),
    ok.

passive_default_closes(S, P) ->
    {ok, [{exit_on_close, true}]} = inet:getopts(S, [exit_on_close]),
    ok = gen_tcp:send(P, <<"x">>),
    ok = gen_tcp:shutdown(P, write),
    {ok, <<"x">>} = gen_tcp:recv(S, 0, 2000),
    {error, closed} = gen_tcp:recv(S, 0, 2000),
    {error, closed} = gen_tcp:send(S, <<"y">>),
    {error, closed} = gen_tcp:recv(P, 0, 2000),
    ok.

active_default_closes(S, P) ->
    ok = inet:setopts(S, [{active, true}]),
    ok = gen_tcp:send(P, <<"x">>),
    ok = gen_tcp:shutdown(P, write),
    receive {tcp, S, <<"x">>} -> ok after 2000 -> error(no_data) end,
    receive {tcp_closed, S} -> ok after 2000 -> error(no_tcp_closed) end,
    {error, closed} = gen_tcp:send(S, <<"y">>),
    {error, closed} = gen_tcp:recv(S, 0, 100),
    {error, closed} = gen_tcp:recv(P, 0, 2000),
    ok.

%% A count's messages reach the owner through its inbox, not from the read
%% that the owner itself runs.
counted_default_closes(S, P) ->
    ok = inet:setopts(S, [{active, 5}]),
    ok = gen_tcp:send(P, <<"x">>),
    ok = gen_tcp:shutdown(P, write),
    receive {tcp, S, <<"x">>} -> ok after 2000 -> error(no_data) end,
    receive {tcp_closed, S} -> ok after 2000 -> error(no_tcp_closed) end,
    {error, closed} = gen_tcp:send(S, <<"y">>),
    {error, closed} = gen_tcp:recv(P, 0, 2000),
    ok.

line_and_exact_reads_close(S, P) ->
    ok = gen_tcp:send(P, <<"ab">>),
    ok = gen_tcp:shutdown(P, write),
    {error, closed} = gen_tcp:recv(S, 5, 2000),
    {error, closed} = gen_tcp:send(S, <<"y">>),
    {ok, L} = gen_tcp:listen(0, [{ip, {127,0,0,1}}, binary, {active, false}]),
    {ok, Port} = inet:port(L),
    {ok, C} = gen_tcp:connect({127,0,0,1}, Port, [binary, {active, false}, {exit_on_close, false}]),
    {ok, A} = gen_tcp:accept(L, 2000),
    ok = gen_tcp:close(L),
    ok = inet:setopts(A, [{packet, line}]),
    ok = gen_tcp:send(C, <<"ab">>),
    ok = gen_tcp:shutdown(C, write),
    {error, closed} = gen_tcp:recv(A, 0, 2000),
    {error, closed} = gen_tcp:send(A, <<"y">>),
    gen_tcp:close(A),
    gen_tcp:close(C),
    ok.

%% Kernel options are left out of getopts and not set by setopts; tos, which
%% the driver sets on the descriptor, is refused.
passive_close_leaves_unconnected(S, P) ->
    ok = gen_tcp:send(P, <<"x">>),
    ok = gen_tcp:shutdown(P, write),
    {ok, <<"x">>} = gen_tcp:recv(S, 0, 2000),
    {error, closed} = gen_tcp:recv(S, 0, 2000),
    {error, enotconn} = gen_tcp:recv(S, 0, 100),
    {error, enotconn} = gen_tcp:recv(S, 5, 0),
    {ok, [{active, false}, {exit_on_close, true}]} =
        inet:getopts(S, [active, nodelay, exit_on_close, linger]),
    {ok, [{packet, 0}, {send_timeout, infinity}, {mode, binary}]} =
        inet:getopts(S, [packet, sndbuf, send_timeout, mode, tos]),
    {error, einval} = inet:getopts(S, [no_such_option]),
    {error, ebadf} = inet:sockname(S),
    ok = inet:setopts(S, [{nodelay, true}, {packet, line}, {send_timeout, 100}]),
    {ok, [{packet, line}, {send_timeout, 100}]} = inet:getopts(S, [packet, send_timeout]),
    {error, einval} = inet:setopts(S, [{send_timeout, -1}]),
    {error, einval} = inet:setopts(S, [{tos, 16}]),
    {error, einval} = inet:setopts(S, [{active, 32768}]),
    ok = inet:setopts(S, [{active, 0}]),
    receive {tcp_passive, S} -> ok after 2000 -> error(no_tcp_passive) end,
    {ok, [{active, false}]} = inet:getopts(S, [active]),
    {error, enotconn} = gen_tcp:recv(S, 0, 100),
    {error, closed} = gen_tcp:send(S, <<"y">>),
    {error, closed} = gen_tcp:recv(P, 0, 2000),
    ok.

%% The driver keeps the port's counters, answers calls that need the
%% descriptor enotconn (port, which reads it, ebadf), and the first send after
%% the end closed, as a send that met the end would be, and every later one
%% enotconn.
unconnected_answers(S, P) ->
    ok = gen_tcp:send(S, <<"abc">>),
    {ok, <<"abc">>} = gen_tcp:recv(P, 3, 2000),
    ok = gen_tcp:send(P, <<"x">>),
    ok = gen_tcp:shutdown(P, write),
    {ok, <<"x">>} = gen_tcp:recv(S, 0, 2000),
    {error, closed} = gen_tcp:recv(S, 0, 2000),
    {error, enotconn} = inet:peername(S),
    {error, ebadf} = inet:port(S),
    {error, enotconn} = gen_tcp:shutdown(S, write),
    {error, enotconn} = gen_tcp:unrecv(S, <<"z">>),
    {ok, [{recv_oct, 1}, {recv_cnt, 1}, {send_oct, 3}, {send_cnt, 1}]} =
        inet:getstat(S, [recv_oct, recv_cnt, send_oct, send_cnt]),
    {error, closed} = gen_tcp:send(S, <<"y">>),
    {error, enotconn} = gen_tcp:send(S, <<"y">>),
    {error, enotconn} = gen_tcp:send(S, <<"y">>),
    {error, closed} = gen_tcp:recv(P, 0, 2000),
    ok = gen_tcp:close(S),
    {error, einval} = inet:getstat(S, [recv_oct]),
    {error, closed} = gen_tcp:send(S, <<"y">>),
    ok.

%% An active mode tells the owner tcp_closed and, under exit_on_close, ends
%% the socket, as OTP ends the port.
activation_ends_unconnected(S, P) ->
    ok = gen_tcp:shutdown(P, write),
    {error, closed} = gen_tcp:recv(S, 0, 2000),
    ok = inet:setopts(S, [{active, once}]),
    receive {tcp_closed, S} -> ok after 2000 -> error(no_tcp_closed) end,
    {error, einval} = inet:getopts(S, [active]),
    {error, einval} = inet:setopts(S, [{active, false}]),
    {error, closed} = gen_tcp:recv(S, 0, 100),
    ok.

%% Without exit_on_close by then the socket stays unconnected in its active
%% mode, and its owner is told tcp_closed only once.
activation_without_exit_on_close_keeps_unconnected(S, P) ->
    ok = gen_tcp:shutdown(P, write),
    {error, closed} = gen_tcp:recv(S, 0, 2000),
    ok = inet:setopts(S, [{exit_on_close, false}]),
    ok = inet:setopts(S, [{active, once}]),
    receive {tcp_closed, S} -> ok after 2000 -> error(no_tcp_closed) end,
    {ok, [{active, once}]} = inet:getopts(S, [active]),
    {error, enotconn} = gen_tcp:recv(S, 0, 100),
    ok = inet:setopts(S, [{active, false}]),
    ok = inet:setopts(S, [{active, true}]),
    ok = inet:setopts(S, [{exit_on_close, true}]),
    {ok, [{active, true}]} = inet:getopts(S, [active]),
    ok = inet:setopts(S, [{active, once}]),
    receive {tcp_closed, S} -> error(told_twice) after 0 -> ok end,
    {error, einval} = inet:getopts(S, [active]),
    ok.

unconnected_follows_its_owner(S, P) ->
    ok = gen_tcp:shutdown(P, write),
    {error, closed} = gen_tcp:recv(S, 0, 2000),
    Self = self(),
    Owner = spawn(fun() ->
                      receive go -> ok end,
                      ok = inet:setopts(S, [{active, true}]),
                      receive {tcp_closed, S} = Closed -> Self ! {self(), Closed}
                      after 2000 -> Self ! {self(), no_tcp_closed}
                      end
                  end),
    ok = gen_tcp:controlling_process(S, Owner),
    {error, enotconn} = gen_tcp:recv(S, 0, 100),
    Owner ! go,
    receive {Owner, {tcp_closed, S}} -> ok after 3000 -> error(no_answer) end,
    ok.

close_ends_unconnected(S, P) ->
    ok = gen_tcp:shutdown(P, write),
    {error, closed} = gen_tcp:recv(S, 0, 2000),
    ok = gen_tcp:close(S),
    {error, einval} = inet:getopts(S, [active]),
    {error, einval} = inet:setopts(S, [{active, false}]),
    {error, closed} = gen_tcp:recv(S, 0, 100),
    ok.

setopts_false_keeps_passive_open(S, P) ->
    ok = inet:setopts(S, [{exit_on_close, false}]),
    {ok, [{exit_on_close, false}]} = inet:getopts(S, [exit_on_close]),
    ok = gen_tcp:send(P, <<"x">>),
    ok = gen_tcp:shutdown(P, write),
    {ok, <<"x">>} = gen_tcp:recv(S, 0, 2000),
    {error, closed} = gen_tcp:recv(S, 0, 2000),
    ok = gen_tcp:send(S, <<"y">>),
    {ok, <<"y">>} = gen_tcp:recv(P, 0, 2000),
    ok.

%% OTP 29.1.3 keeps the active option and remembers its first tcp_closed
%% across both reactivation and the later passive close of the descriptor.
setopts_false_keeps_active_open(S, P) ->
    ok = inet:setopts(S, [{active, once}, {exit_on_close, false}]),
    ok = gen_tcp:shutdown(P, write),
    receive {tcp_closed, S} -> ok after 2000 -> error(no_tcp_closed) end,
    {ok, [{active, once}]} = inet:getopts(S, [active]),
    ok = inet:setopts(S, [{active, once}]),
    receive {tcp_closed, S} -> error(told_twice_after_fin) after 100 -> ok end,
    ok = gen_tcp:send(S, <<"y">>),
    {ok, <<"y">>} = gen_tcp:recv(P, 0, 2000),
    ok = inet:setopts(S, [{active, false}, {exit_on_close, true}]),
    {error, closed} = gen_tcp:recv(S, 0, 2000),
    {error, enotconn} = gen_tcp:recv(S, 0, 0),
    ok = inet:setopts(S, [{exit_on_close, false}]),
    ok = inet:setopts(S, [{active, once}]),
    %% A queued close would precede the passive notice in the same inbox.
    ok = inet:setopts(S, [{active, 0}]),
    receive
        {tcp_closed, S} -> error(told_twice_after_passive_close);
        {tcp_passive, S} -> ok
    after 2000 -> error(no_passive_after_close)
    end,
    ok = inet:setopts(S, [{exit_on_close, true}]),
    ok = inet:setopts(S, [{active, once}]),
    {error, einval} = inet:getopts(S, [active]),
    ok.

accepted_socket_inherits(S, P) ->
    {ok, [{exit_on_close, false}]} = inet:getopts(S, [exit_on_close]),
    ok = gen_tcp:shutdown(P, write),
    {error, closed} = gen_tcp:recv(S, 0, 2000),
    ok = gen_tcp:send(S, <<"y">>),
    {ok, <<"y">>} = gen_tcp:recv(P, 0, 2000),
    ok.

connect_option_applies(S, P) ->
    {ok, [{exit_on_close, false}]} = inet:getopts(S, [exit_on_close]),
    ok = gen_tcp:shutdown(P, write),
    {error, closed} = gen_tcp:recv(S, 0, 2000),
    ok = gen_tcp:send(S, <<"y">>),
    {ok, <<"y">>} = gen_tcp:recv(P, 0, 2000),
    ok.

bad_values() ->
    {ok, L} = gen_tcp:listen(0, [{ip, {127,0,0,1}}, binary, {active, false}]),
    {ok, [{exit_on_close, true}]} = inet:getopts(L, [exit_on_close]),
    {error, einval} = inet:setopts(L, [{exit_on_close, bogus}]),
    {ok, [{exit_on_close, true}]} = inet:getopts(L, [exit_on_close]),
    ok = gen_tcp:close(L),
    badarg = try gen_tcp:listen(0, [{exit_on_close, bogus}]) catch _:Reason -> Reason end,
    ok.

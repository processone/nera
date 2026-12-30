%% EXPECT: tcp_exit_on_close_ok
-module(tcp_exit_on_close).
-export([test/0]).

%% Intent: gen_tcp honours {exit_on_close, Bool} as OTP does. With the default,
%% true, a read that sees the peer's end closes the socket: a later send fails
%% and the peer reads the end of the stream. With false the socket stays open
%% for writing. Every expected value is what BEAM (OTP 29.1) answers to the
%% same steps.

test() ->
    ok = with_pair([], [], fun passive_default_closes/2),
    ok = with_pair([], [], fun active_default_closes/2),
    ok = with_pair([], [], fun counted_default_closes/2),
    ok = with_pair([], [], fun line_and_exact_reads_close/2),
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

setopts_false_keeps_active_open(S, P) ->
    ok = inet:setopts(S, [{active, once}, {exit_on_close, false}]),
    ok = gen_tcp:shutdown(P, write),
    receive {tcp_closed, S} -> ok after 2000 -> error(no_tcp_closed) end,
    ok = gen_tcp:send(S, <<"y">>),
    {ok, <<"y">>} = gen_tcp:recv(P, 0, 2000),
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

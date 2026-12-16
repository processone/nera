%% SKIP: standalone fixture for the non-Mio/non-Windows blocking TCP path
%% NERA-622: preserve the fallback's one read per activation and delivery
%% of a submitted read after demotion, rather than imposing Mio semantics.
-module(tcp_fallback_contract).
-export([test/0]).

test() ->
    ok = with_pair(fun one_shot_active/2),
    ok = with_pair(fun pending_read_after_demotion/2),
    ok = with_pair(fun rearm_to_observe_peer_fin/2),
    io:format("tcp_fallback_contract_ok~n").

one_shot_active(Socket, Peer) ->
    ok = inet:setopts(Socket, [{active, true}]),
    ok = gen_tcp:send(Peer, <<"first response\r\nnext response\r\n">>),
    <<"first response\r\n">> = next_active(Socket),
    %% The second complete line is already sent, but no reader was re-armed.
    receive
        {tcp, Socket, Extra} -> erlang:error({unexpected_second_delivery, Extra})
    after 100 -> ok
    end,
    ok = inet:setopts(Socket, [{active, false}]),
    {ok, <<"next response\r\n">>} = gen_tcp:recv(Socket, 0, 2000),
    ok.

pending_read_after_demotion(Socket, Peer) ->
    ok = inet:setopts(Socket, [{active, once}]),
    ok = inet:setopts(Socket, [{active, false}]),
    %% The peer sends only after demotion, so the first read cannot complete
    %% before the mode changes. It owns precisely one line.
    ok = gen_tcp:send(Peer, <<"in-flight\nnow passive\n">>),
    <<"in-flight\n">> = next_active(Socket),
    {ok, <<"now passive\n">>} = gen_tcp:recv(Socket, 0, 2000),
    ok.

rearm_to_observe_peer_fin(Socket, Peer) ->
    ok = inet:setopts(Socket, [{active, true}]),
    ok = gen_tcp:send(Peer, <<"complete line\r\nunterminated tail">>),
    ok = gen_tcp:close(Peer),
    <<"complete line\r\n">> = next_active(Socket),
    receive
        {tcp_closed, Socket} -> erlang:error(unexpected_close_without_rearm)
    after 100 -> ok
    end,
    ok = inet:setopts(Socket, [{active, once}]),
    receive
        {tcp_closed, Socket} -> ok;
        Message -> erlang:error({unexpected_fin_message, Message})
    after 2000 -> erlang:error(peer_fin_missing_after_rearm)
    end.

next_active(Socket) ->
    receive
        {tcp, Socket, Data} -> Data;
        Message -> erlang:error({unexpected_active_message, Message})
    after 2000 -> erlang:error(active_message_missing)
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

%% EXPECT: tcp_connect_late_native_ok
%% A timed connect that completes after its caller stopped waiting must leave
%% nothing open. The fixture plays the caller of the connect helper, so each
%% late completion is forced at a known step instead of raced against a
%% deadline: the helper has connected and offered the socket, and the caller
%% then aborts, exits, answers after the deadline, or answers in time. The
%% listener side sees the connection close in the first three and stay open in
%% the last. The helper is Nera's own gen_tcp code, so this runs on Nera only.
-module(tcp_connect_late_native).
-export([test/0]).

test() ->
    {ok, L} = gen_tcp:listen(0, [{ip, {127, 0, 0, 1}}, {active, false}, binary]),
    {ok, Port} = inet:port(L),
    ok = caller_aborts(L, Port),
    ok = caller_exits_before_go(L, Port),
    ok = go_after_deadline(L, Port),
    ok = go_in_time(L, Port),
    ok = public_timeout_while_helper_held(L, Port),
    ok = gen_tcp:close(L),
    io:format("tcp_connect_late_native_ok~n").

start_helper(Caller, Port, Budget) ->
    Ref = make_ref(),
    Deadline = erlang:monotonic_time(millisecond) + Budget,
    Helper = spawn(fun() ->
        gen_tcp:connect_helper(Caller, Ref, {127, 0, 0, 1}, Port, [binary, {active, false}], Deadline)
    end),
    {Ref, Helper, Deadline}.

peer_closed(L) ->
    {ok, Peer} = gen_tcp:accept(L, 2000),
    {error, closed} = gen_tcp:recv(Peer, 0, 2000),
    ok = gen_tcp:close(Peer).

caller_aborts(L, Port) ->
    {Ref, Helper, _} = start_helper(self(), Port, 5000),
    {ok, _Socket} = receive {Ref, {ok, S}} -> {ok, S} after 2000 -> exit(no_offer) end,
    Helper ! {Ref, abort},
    ok = peer_closed(L).

caller_exits_before_go(L, Port) ->
    Test = self(),
    Caller = spawn(fun() ->
        {Ref, _Helper, _} = start_helper(self(), Port, 5000),
        receive {Ref, {ok, _}} -> Test ! offered end,
        receive never -> ok end
    end),
    receive offered -> ok after 2000 -> exit(no_offer) end,
    exit(Caller, kill),
    ok = peer_closed(L).

go_after_deadline(L, Port) ->
    {Ref, Helper, Deadline} = start_helper(self(), Port, 150),
    {ok, _Socket} = receive {Ref, {ok, S}} -> {ok, S} after 2000 -> exit(no_offer) end,
    receive after max(0, Deadline - erlang:monotonic_time(millisecond)) + 20 -> ok end,
    Helper ! {Ref, go},
    ok = peer_closed(L),
    receive {Ref, handed} -> exit(handed_after_deadline) after 100 -> ok end.

go_in_time(L, Port) ->
    {Ref, Helper, _} = start_helper(self(), Port, 5000),
    {ok, Socket} = receive {Ref, {ok, S}} -> {ok, S} after 2000 -> exit(no_offer) end,
    Helper ! {Ref, go},
    receive {Ref, handed} -> ok after 2000 -> exit(not_handed) end,
    {ok, Peer} = gen_tcp:accept(L, 2000),
    ok = gen_tcp:send(Socket, <<"live">>),
    {ok, <<"live">>} = gen_tcp:recv(Peer, 4, 2000),
    ok = gen_tcp:close(Socket),
    {error, closed} = gen_tcp:recv(Peer, 0, 2000),
    ok = gen_tcp:close(Peer).

%% connect/4's own code, with the helper held (through connect_held/5) after it took go: the caller must
%% return timeout at its deadline without waiting for the helper, leave no
%% reply behind, and leave the connection closed for the peer.
public_timeout_while_helper_held(L, Port) ->
    Test = self(),
    Hold = fun() -> Test ! {held, self()}, receive release -> ok end end,
    Caller = spawn(fun() ->
        Started = erlang:monotonic_time(millisecond),
        Result = gen_tcp:connect_held({127, 0, 0, 1}, Port, [binary, {active, false}], 300, Hold),
        Elapsed = erlang:monotonic_time(millisecond) - Started,
        Stale = receive Message -> {stale, Message} after 100 -> none end,
        Test ! {done, Result, Elapsed, Stale}
    end),
    Helper = receive {held, H} -> H after 2000 -> exit(helper_not_held) end,
    receive
        {done, {error, timeout}, Elapsed, none} when Elapsed >= 280, Elapsed < 1000 -> ok;
        {done, Other, Elapsed2, Stale2} -> exit({caller_returned, Other, Elapsed2, Stale2})
    after 3000 -> exit(caller_did_not_return)
    end,
    Helper ! release,
    ok = peer_closed(L).

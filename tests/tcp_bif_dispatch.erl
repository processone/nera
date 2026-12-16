%% EXPECT: tcp_bif_dispatch_ok
%% NERA-622: the shared TCP core must preserve the direct and dynamic BIF
%% entry points, including socket ownership and Erlang result terms.
-module(tcp_bif_dispatch).
-export([test/0]).

test() ->
    ok = exchange(fun(Socket, Length, Timeout) -> gen_tcp:recv(Socket, Length, Timeout) end,
                  fun(Socket, Opts) -> inet:setopts(Socket, Opts) end,
                  fun(Socket, Owner) -> gen_tcp:controlling_process(Socket, Owner) end),
    ok = exchange(fun(Socket, Length, Timeout) ->
                      call(gen_tcp, recv, [Socket, Length, Timeout])
                  end,
                  fun(Socket, Opts) -> call(inet, setopts, [Socket, Opts]) end,
                  fun(Socket, Owner) ->
                      call(gen_tcp, controlling_process, [Socket, Owner])
                  end),
    io:format("tcp_bif_dispatch_ok~n").

exchange(Recv, Setopts, ControllingProcess) ->
    {ok, Listener} = gen_tcp:listen(0, [{ip, {127,0,0,1}}, binary, {active, false}, {packet, line}]),
    {ok, Port} = inet:port(Listener),
    {ok, Peer} = gen_tcp:connect({127,0,0,1}, Port, [binary, {active, false}]),
    {ok, Socket} = gen_tcp:accept(Listener),
    ok = gen_tcp:close(Listener),
    try
        ok = gen_tcp:send(Peer, <<"Name: nera\r\nMode: binary\n">>),
        {ok, <<"Name: nera\r\n">>} = Recv(Socket, 0, 2000),
        {ok, <<"Mode: binary\n">>} = Recv(Socket, 0, 2000),
        {error, timeout} = Recv(Socket, 0, 0),
        ok = expect_badarg(fun() -> Recv(Socket, -1, 2000) end),
        ok = expect_badarg(fun() -> Recv(Socket, 0, -1) end),
        Parent = self(),
        {Owner, Ref} = spawn_monitor(fun() -> active_owner(Parent, Socket, Setopts) end),
        ok = ControllingProcess(Socket, Owner),
        Owner ! activate,
        receive
            {armed, Owner} -> ok
        after 2000 -> erlang:error(owner_did_not_arm)
        end,
        ok = gen_tcp:send(Peer, <<255>>),
        receive
            {'DOWN', Ref, process, Owner, normal} -> ok;
            {'DOWN', Ref, process, Owner, Reason} -> erlang:error({active_owner, Reason})
        after 2000 -> erlang:error(active_owner_did_not_exit)
        end,
        {error, closed} = Recv(Peer, 0, 2000),
        ok
    after
        gen_tcp:close(Peer),
        gen_tcp:close(Socket)
    end.

active_owner(Parent, Socket, Setopts) ->
    receive activate -> ok after 2000 -> erlang:error(activation_not_requested) end,
    ok = Setopts(Socket, [{active, once}, {packet, raw}]),
    Parent ! {armed, self()},
    receive
        {tcp, Socket, <<255>>} -> ok;
        Message -> erlang:error({unexpected_active_message, Message})
    after 2000 -> erlang:error(active_message_missing)
    end.

call(Module, Function, Args) -> erlang:apply(Module, Function, Args).

expect_badarg(F) ->
    try F() of
        Result -> erlang:error({expected_badarg, Result})
    catch error:badarg -> ok
    end.

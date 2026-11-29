%% EXPECT: bif_send_ok
-module(bif_send).
-export([test/0]).

test() ->
    Parent = self(),
    Name = bif_send_peer,
    {Pid, Ref} = spawn_monitor(fun() ->
        true = register(Name, self()),
        Parent ! {self(), ready},
        echo(Parent)
    end),
    receive {Pid, ready} -> ok end,
    Node = nonode@nohost,
    Node = node(),
    lists:foreach(fun(Dest) ->
        Messages = send_all(Dest),
        Pid ! barrier,
        Messages = receive {Pid, barrier, Received} -> Received end
    end, [Pid, Name, {Name, Node}]),
    io:format("pid, name and local tuple: four ordered messages each, including priority sends~n"),
    ok = other_node(Name),
    Pid ! stop,
    receive {'DOWN', Ref, process, Pid, normal} -> ok end,
    undefined = whereis(Name),
    _ = send_all(Pid),
    _ = send_all({Name, Node}),
    io:format("dead pid and unregistered local tuple: send succeeds~n"),
    ok = bad_dest(Name),
    ok = bad_dest({self(), Node}),
    ok = bad_dest({Name, 0}),
    ok = bad_dest(42),
    lists:foreach(fun bad_options/1, [false, [unknown], [noconnect, 42], [nosuspend | bad_tail]]),
    receive Unexpected -> erlang:error({unexpected_message, Unexpected}) after 0 -> ok end,
    io:format("invalid destinations and options: badarg without delivery~n"),
    io:format("bif_send_ok~n").

echo(Parent) -> echo(Parent, []).

echo(Parent, Reversed) ->
    receive
        barrier ->
            Parent ! {self(), barrier, lists:reverse(Reversed)},
            echo(Parent, []);
        stop -> ok;
        Msg -> echo(Parent, [Msg | Reversed])
    end.

send_all(Dest) ->
    M1 = {direct2, [-3, <<"payload">>]},
    M2 = {apply2, [1, 2]},
    M3 = {direct3, [-4, <<"payload">>]},
    M4 = {apply3, [3, 4]},
    M1 = erlang:send(Dest, M1),
    M2 = dynamic_send([Dest, M2]),
    ok = erlang:send(Dest, M3, [priority]),
    ok = dynamic_send([Dest, M4, [noconnect, nosuspend, priority, noconnect]]),
    [M1, M2, M3, M4].

%% Keep both the module and function dynamic so this reaches runtime apply.
dynamic_send(Args) -> apply(id(erlang), id(send), Args).

other_node(Name) ->
    Dest = {Name, 'bif_send@elsewhere'},
    remote_direct = erlang:send(Dest, remote_direct),
    remote_apply = dynamic_send([Dest, remote_apply]),
    ok = erlang:send(Dest, remote_plain, []),
    ok = dynamic_send([Dest, remote_nosuspend, [nosuspend, priority]]),
    noconnect = erlang:send(Dest, remote_noconnect, [noconnect, priority]),
    noconnect = dynamic_send([Dest, remote_both, [nosuspend, priority, noconnect]]),
    %% A same-name process exists locally. The barrier would report any misdelivery.
    Name ! barrier,
    receive {_, barrier, []} -> ok; Other -> erlang:error({remote_delivery, Other}) end,
    io:format("remote tuple: dropped; noconnect only when requested~n").

bad_dest(Dest) ->
    ok = badarg(fun() -> erlang:send(Dest, wrong) end),
    ok = badarg(fun() -> dynamic_send([Dest, wrong]) end),
    ok = badarg(fun() -> erlang:send(Dest, wrong, [noconnect]) end),
    badarg(fun() -> dynamic_send([Dest, wrong, []]) end).

bad_options(Options) ->
    Pid = self(),
    ok = badarg(fun() -> erlang:send(Pid, wrong, Options) end),
    badarg(fun() -> dynamic_send([Pid, wrong, Options]) end).

badarg(Call) ->
    try Call() of
        Value -> erlang:error({expected_badarg, Value})
    catch
        error:badarg -> ok
    end.

id(X) -> X.

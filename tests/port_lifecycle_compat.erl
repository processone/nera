%% MODULES: port_compat_support.erl
-module(port_lifecycle_compat).
-export([test/0]).

test() ->
    Parent = self(),
    {Owner, Ref} = spawn_monitor(fun() ->
        Port = port_compat_support:open(),
        Parent ! {opened, Port},
        receive stop -> ok end
    end),
    Port = receive {opened, P} -> P end,
    {connected, Owner} = erlang:port_info(Port, connected),
    Owner ! stop,
    receive {'DOWN', Ref, process, Owner, normal} -> ok end,
    undefined = erlang:port_info(Port, connected),
    false = lists:member(Port, erlang:ports()),
    badarg = try erlang:port_command(Port, <<"data">>) of _ -> unexpected catch error:badarg -> badarg end,
    badarg = try open_port({spawn, "cat"}, [not_a_port_option]) of _ -> unexpected catch error:badarg -> badarg end,
    ok.

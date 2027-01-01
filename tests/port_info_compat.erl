%% MODULES: port_compat_support.erl
-module(port_info_compat).
-export([test/0]).

test() ->
    Port = port_compat_support:open(),
    {connected, Owner} = erlang:port_info(Port, connected),
    Owner = self(),
    {name, Name} = erlang:port_info(Port, name),
    true = is_list(Name),
    true = erlang:port_close(Port),
    ok.

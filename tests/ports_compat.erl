%% MODULES: port_compat_support.erl
-module(ports_compat).
-export([test/0]).

test() ->
    Port = port_compat_support:open(),
    true = lists:member(Port, erlang:ports()),
    true = erlang:port_close(Port),
    false = lists:member(Port, erlang:ports()),
    ok.

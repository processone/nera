%% MODULES: port_compat_support.erl
-module(port_command_compat).
-export([test/0]).

test() ->
    Port = port_compat_support:open(),
    true = erlang:port_command(Port, <<"hello\n">>),
    <<"hello\n">> = port_compat_support:read_bytes(Port, 6, <<>>),
    true = erlang:port_close(Port),
    ok.

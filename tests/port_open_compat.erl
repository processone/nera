%% MODULES: port_compat_support.erl
-module(port_open_compat).
-export([test/0]).

test() ->
    Port = port_compat_support:open(),
    true = is_port(Port),
    true = erlang:port_close(Port),
    {Executable, Args} = port_compat_support:executable(),
    true = is_list(Executable),
    ExecPort = open_port({spawn_executable, Executable}, [binary, {args, Args}]),
    true = is_port(ExecPort),
    true = erlang:port_close(ExecPort),
    ok.

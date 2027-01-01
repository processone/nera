%% MODULES: port_compat_support.erl
-module(port_open_compat).
-export([test/0]).

test() ->
    Port = port_compat_support:open(),
    true = is_port(Port),
    Node = node(),
    Node = node(Port),
    true = erlang:port_close(Port),
    {Executable, Args} = port_compat_support:executable(),
    true = is_list(Executable),
    ExecPort = open_port({spawn_executable, Executable}, [binary, {args, Args}]),
    true = is_port(ExecPort),
    true = erlang:port_close(ExecPort),
    Missing = "./nera-missing-executable-" ++ os:getpid(),
    {error, enoent} = file:read_file_info(Missing),
    ok = try open_port({spawn_executable, Missing}, []) of
        _ -> unexpected_success
    catch error:enoent -> ok end,
    ok.

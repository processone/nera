%% MODULES: port_compat_support.erl
-module(port_close_compat).
-export([test/0]).

test() ->
    Old = process_flag(trap_exit, true),
    Port = port_compat_support:open(),
    true = erlang:port_close(Port),
    receive {'EXIT', Port, normal} -> ok end,
    true = process_flag(trap_exit, Old),
    undefined = erlang:port_info(Port, connected),
    badarg = try erlang:port_close(Port) of _ -> unexpected catch error:badarg -> badarg end,
    ok.

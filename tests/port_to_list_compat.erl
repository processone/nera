%% MODULES: port_compat_support.erl
-module(port_to_list_compat).
-export([test/0]).

test() ->
    Port = port_compat_support:open(),
    "#Port<0." ++ Rest = erlang:port_to_list(Port),
    true = length(Rest) >= 2,
    Port = binary_to_term(term_to_binary(Port)),
    #{Port := value} = #{Port => value},
    self() ! {port, Port},
    receive {port, Port} -> ok end,
    true = erlang:port_close(Port),
    ok.

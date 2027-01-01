-module(port_environment_compat).
-export([test/0]).

test() ->
    Command = case os:type() of
        {win32, _} -> "cmd /C \"echo %NERA_PORT_FIXTURE%\"";
        _ -> "sh -c 'printf %s \"$NERA_PORT_FIXTURE\"'"
    end,
    Port = open_port({spawn, Command},
                     [binary, exit_status, {env, [{"NERA_PORT_FIXTURE", "port-environment"}]}]),
    Data = collect(Port, <<>>),
    true = binary:match(Data, <<"port-environment">>) =/= nomatch,
    undefined = erlang:port_info(Port, connected),
    ok.

collect(Port, Acc) ->
    receive
        {Port, {data, Bytes}} -> collect(Port, <<Acc/binary, Bytes/binary>>);
        {Port, {exit_status, 0}} -> Acc
    end.

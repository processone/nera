-module(port_exit_status_compat).
-export([test/0]).

test() ->
    Command = case os:type() of
        {win32, _} -> "cmd /C \"echo stdout & echo stderr 1>&2 & exit /b 7\"";
        _ -> "sh -c 'printf stdout; printf stderr >&2; exit 7'"
    end,
    Port = open_port({spawn, Command}, [binary, exit_status, stderr_to_stdout, use_stdio]),
    Data = collect(Port, <<>>),
    true = binary:match(Data, <<"stdout">>) =/= nomatch,
    true = binary:match(Data, <<"stderr">>) =/= nomatch,
    undefined = erlang:port_info(Port, connected),
    ok.

collect(Port, Acc) ->
    receive
        {Port, {data, Bytes}} -> collect(Port, <<Acc/binary, Bytes/binary>>);
        {Port, {exit_status, 7}} -> Acc
    end.

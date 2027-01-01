-module(port_compat_support).
-export([open/0, executable/0, read_line/2]).

open() ->
    Command = case os:type() of {win32, _} -> "more"; _ -> "cat" end,
    open_port({spawn, Command}, [binary]).

executable() ->
    case os:type() of
        {win32, _} -> {os:find_executable("more"), []};
        _ -> {os:find_executable("cat"), []}
    end.

read_line(Port, Bytes) ->
    case binary:match(Bytes, <<"\n">>) of
        nomatch ->
            receive
                {Port, {data, Data}} -> read_line(Port, <<Bytes/binary, Data/binary>>)
            end;
        _ -> binary:replace(Bytes, <<"\r">>, <<>>, [global])
    end.

-module(port_compat_support).
-export([open/0, executable/0, read_bytes/3]).

open() ->
    Command = case os:type() of {win32, _} -> "more"; _ -> "cat" end,
    open_port({spawn, Command}, [binary]).

executable() ->
    case os:type() of
        {win32, _} -> {os:find_executable("more"), []};
        _ -> {os:find_executable("cat"), []}
    end.

read_bytes(_, Count, Bytes) when byte_size(Bytes) >= Count -> Bytes;
read_bytes(Port, Count, Bytes) ->
    receive
        {Port, {data, Data}} -> read_bytes(Port, Count, <<Bytes/binary, Data/binary>>)
    end.

%% The io calls that take a device. Standard output stays native; other
%% devices are standard_error or processes speaking the io protocol.
-module(io).
-export([format/3, fwrite/3, put_chars/2, get_line/1, get_line/2, columns/0, columns/1]).

format(Device, Format, Data) -> put_chars(Device, io_lib:format(Format, Data)).

fwrite(Device, Format, Data) -> format(Device, Format, Data).

put_chars(standard_io, Chars) -> io:put_chars(Chars);
put_chars(standard_error, Chars) ->
    nera_internal:write_stderr(unicode:characters_to_binary(Chars)),
    ok;
put_chars(Device, Chars) when is_pid(Device) ->
    request(Device, {put_chars, unicode, Chars});
put_chars(_, _) -> erlang:error(badarg).

get_line(Prompt) -> get_line(standard_io, Prompt).

get_line(standard_io, Prompt) ->
    io:put_chars(Prompt),
    case nera_internal:read_stdin_line() of
        {ok, <<>>} -> eof;
        {ok, Line} -> binary_to_list(Line);
        {error, _} -> {error, terminated}
    end;
get_line(Device, Prompt) when is_pid(Device) ->
    request(Device, {get_line, unicode, Prompt});
get_line(_, _) -> erlang:error(badarg).

%% A native program has no terminal width to report.
columns() -> {error, enotsup}.

columns(_Device) -> {error, enotsup}.

request(Device, Request) ->
    Ref = erlang:monitor(process, Device),
    Device ! {io_request, self(), Ref, Request},
    receive
        {io_reply, Ref, Reply} ->
            erlang:demonitor(Ref, [flush]),
            Reply;
        {'DOWN', Ref, process, Device, _} -> {error, terminated}
    end.

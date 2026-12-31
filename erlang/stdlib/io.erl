%% The io calls that take a device. Standard output stays native; other
%% devices are standard_error or processes speaking the io protocol.
-module(io).
-export([format/3, fwrite/3, put_chars/2, get_line/1, get_line/2,
         scan_erl_exprs/3, columns/0, columns/1]).

format(Device, Format, Data) -> put_chars(Device, io_lib:format(Format, Data)).

fwrite(Device, Format, Data) -> format(Device, Format, Data).

put_chars(standard_io, Chars) -> io:put_chars(Chars);
put_chars(standard_error, Chars) ->
    nera_internal:write_stderr(Chars);
put_chars(Device, Chars) when is_pid(Device) ->
    request(Device, {put_chars, unicode, Chars});
put_chars(_, _) -> erlang:error(badarg).

get_line(Prompt) -> get_line(standard_io, Prompt).

get_line(standard_io, Prompt) ->
    io:put_chars(Prompt),
    case erase('$nera_scan_stdin') of
        Buffered when is_binary(Buffered), byte_size(Buffered) > 0 -> binary_to_list(Buffered);
        _ ->
            case nera_internal:read_stdin_line() of
                {ok, <<>>} -> eof;
                {ok, Line} -> binary_to_list(Line);
                {error, _} -> {error, terminated}
            end
    end;
get_line(Device, Prompt) when is_pid(Device) ->
    request(Device, {get_line, unicode, Prompt});
get_line(_, _) -> erlang:error(badarg).

scan_erl_exprs(Device, Prompt, Location) when is_pid(Device) ->
    request(Device, {get_until, unicode, Prompt, erl_scan, tokens, [Location, []]});
scan_erl_exprs(Device, Prompt, Location)
        when Device =:= standard_io; element(1, Device) =:= file_descriptor ->
    case Location of
        Line when is_integer(Line), Line >= 0 -> scan_file(Device, Prompt, Location, [], none);
        {Line, Column} when is_integer(Line), Line >= 0, is_integer(Column), Column >= 1 ->
            scan_file(Device, Prompt, Location, [], none);
        _ -> {error, tokens}
    end;
scan_erl_exprs(_, _, _) -> {error, arguments}.

scan_file(Device, Prompt, Location, Acc, Previous) ->
    case scan_read_byte(Device, Prompt) of
        {ok, Byte} -> scan_byte(Device, Prompt, Location, Acc, Previous, Byte);
        eof -> nera_internal:scan_erl_exprs(list_to_binary(lists:reverse(Acc)), Location, true);
        {error, _} = Error -> Error
    end.

scan_read_byte(standard_io, Prompt) ->
    case get('$nera_scan_stdin') of
        <<Byte, Rest/binary>> -> put('$nera_scan_stdin', Rest), {ok, Byte};
        _ ->
            io:put_chars(Prompt),
            case nera_internal:read_stdin_line() of
                {ok, <<>>} -> eof;
                {ok, <<Byte, Rest/binary>>} -> put('$nera_scan_stdin', Rest), {ok, Byte};
                {error, _} = Error -> Error
            end
    end;
scan_read_byte(Device, _) ->
    case file:read(Device, 1) of
        {ok, [Byte]} -> {ok, Byte};
        {ok, <<Byte>>} -> {ok, Byte};
        Other -> Other
    end.

scan_byte(Device, Prompt, Location, Acc, $., $%) ->
    case nera_internal:scan_erl_exprs(list_to_binary(lists:reverse(Acc)), Location, false) of
        more -> scan_file(Device, Prompt, Location, [$% | Acc], $%);
        Result ->
            case scan_unread(Device, $%) of
                ok -> Result;
                {error, _} = Error -> Error
            end
    end;
scan_byte(Device, Prompt, Location, Acc, $., Byte)
        when Byte =:= $\s; Byte =:= $\t; Byte =:= $\r; Byte =:= $\n ->
    Next = [Byte | Acc],
    case nera_internal:scan_erl_exprs(list_to_binary(lists:reverse(Next)), Location, false) of
        more -> scan_file(Device, Prompt, Location, Next, Byte);
        Result -> Result
    end;
scan_byte(Device, Prompt, Location, Acc, _, Byte) ->
    scan_file(Device, Prompt, Location, [Byte | Acc], Byte).

scan_unread(standard_io, Byte) ->
    Rest = get('$nera_scan_stdin'),
    put('$nera_scan_stdin', <<Byte, Rest/binary>>),
    ok;
scan_unread(Device, _) ->
    case file:position(Device, {cur, -1}) of
        {ok, _} -> ok;
        {error, _} = Error -> Error
    end.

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

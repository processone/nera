-module(nera_ets_file).
-export([write/2, read/1]).

write(Table, File) ->
    try nera_internal:ets_access(Table, read) of
        true -> write_readable(Table, File)
    catch error:badarg -> {error, badtab}
    end.

write_readable(Table, File) ->
    case ets:info(Table, type) of
        undefined -> {error, badtab};
        Type ->
            Rows = ets:tab2list(Table),
            case lists:all(fun portable/1, Rows) of
                false -> {error, unsupported_term};
                true ->
                    Header = {{name, ets:info(Table, name)}, {type, Type},
                              {protection, ets:info(Table, protection)},
                              {named_table, ets:info(Table, named_table)},
                              {keypos, ets:info(Table, keypos)}, {size, length(Rows)},
                              {major_version, 1}, {minor_version, 0}, {extended_info, []}},
                    write_file(File, [Header | Rows])
            end
    end.

write_file(File, Terms) ->
    case file:open(File, [write, raw, binary]) of
        {ok, Device} ->
            Result = case file:write(Device, <<1,2,3,4,99,88,77,11>>) of
                ok -> write_terms(Device, Terms);
                Error -> Error
            end,
            Close = file:close(Device),
            case {Result, Close} of
                {ok, ok} -> ok;
                {{error, Reason}, _} -> {error, {file_error, File, Reason}};
                {_, {error, Reason}} -> {error, {file_error, File, Reason}}
            end;
        {error, Reason} -> {error, {file_error, File, Reason}}
    end.

write_terms(_, []) -> ok;
write_terms(Device, [Term | Terms]) ->
    Binary = term_to_binary(Term),
    Size = byte_size(Binary),
    SizeBinary = <<Size:32>>,
    Prefix = case Size < 65528 of
        true -> [SizeBinary, <<98,87,76,65>>];
        false -> [SizeBinary, <<98,87,76,65>>, erlang:md5(SizeBinary)]
    end,
    case file:write(Device, [Prefix, Binary]) of
        ok -> write_terms(Device, Terms);
        Error -> Error
    end.

%% Nera's ETF writer cannot preserve these values; refuse a lossy dump.
portable(Term) when is_atom(Term); is_integer(Term); is_float(Term); is_binary(Term) -> true;
portable([]) -> true;
portable([H | T]) -> portable(H) andalso portable(T);
portable(Term) when is_tuple(Term) -> portable(tuple_to_list(Term));
portable(Term) when is_map(Term) -> portable(maps:to_list(Term));
portable(_) -> false.

read(File) ->
    case file:read_file(File) of
        {ok, Contents} ->
            try decode_file(Contents) of
                {Header, Rows} -> create_table(Header, Rows)
            catch _:_ -> {error, badfile}
            end;
        {error, Reason} -> {error, {read_error, {file_error, File, Reason}}}
    end.

decode_file(<<1,2,3,4,99,88,77,11, Records/binary>>) -> decode_records(Records);
decode_file(<<1,2,3,4,6,7,8,9, Records/binary>>) -> decode_records(Records).

decode_records(Records) ->
    {Header, Rest} = take_record(Records),
    Metadata = header(Header),
    {Metadata, read_rows(Rest, [])}.

read_rows(<<>>, Acc) -> lists:reverse(Acc);
read_rows(Records, Acc) ->
    {Binary, Rest} = take_record(Records),
    case binary_to_term(Binary) of
        ['$end_of_table', _] -> lists:reverse(Acc);
        Row -> read_rows(Rest, [Row | Acc])
    end.

take_record(<<Size:32, 98,87,76,65, Rest/binary>>) when Size < 65528 ->
    <<Term:Size/binary, Tail/binary>> = Rest,
    {Term, Tail};
take_record(<<Size:32, 98,87,76,65, Digest:16/binary, Rest/binary>>) ->
    Digest = erlang:md5(<<Size:32>>),
    <<Term:Size/binary, Tail/binary>> = Rest,
    {Term, Tail};
take_record(<<Size:32, 12,33,44,55, Rest/binary>>) ->
    <<Term:Size/binary, Tail/binary>> = Rest,
    {Term, Tail}.

header(<<131, 104, Count:8, Rest/binary>>) -> header_fields(Count, Rest, []);
header(<<131, 105, Count:32, Rest/binary>>) -> header_fields(Count, Rest, []).

header_fields(0, <<>>, Fields) -> Fields;
header_fields(N, <<104, 2, Encoded/binary>>, Fields) when N > 0 ->
    {Key, ValueBytes} = decode_one(Encoded),
    %% Restoring a table does not restore its identifier, owner, or heir.
    {Value, Tail} = case {Key, ValueBytes} of
            {id, _} -> {undefined, skip_reference(ValueBytes)};
            {Field, <<88, PidBytes/binary>>} when Field =:= owner; Field =:= heir ->
                {undefined, skip_pid(PidBytes)};
            _ -> decode_one(ValueBytes)
        end,
    header_fields(N - 1, Tail, [{Key, Value} | Fields]).

decode_one(Bytes) ->
    {Value, Used} = binary_to_term(<<131, Bytes/binary>>, [used]),
    Length = Used - 1,
    <<_:Length/binary, Rest/binary>> = Bytes,
    {Value, Rest}.

skip_pid(Bytes) ->
    {Node, AfterNode} = decode_one(Bytes),
    true = is_atom(Node),
    <<_Id:32, _Serial:32, _Creation:32, Tail/binary>> = AfterNode,
    Tail.

skip_reference(<<90, Count:16, Rest/binary>>) ->
    {_, AfterNode} = decode_one(Rest),
    Length = 4 + 4 * Count,
    <<_:Length/binary, Tail/binary>> = AfterNode,
    Tail;
skip_reference(<<114, Count:16, Rest/binary>>) ->
    {_, AfterNode} = decode_one(Rest),
    Length = 1 + 4 * Count,
    <<_:Length/binary, Tail/binary>> = AfterNode,
    Tail;
skip_reference(<<101, Rest/binary>>) ->
    {_, AfterNode} = decode_one(Rest),
    <<_:5/binary, Tail/binary>> = AfterNode,
    Tail.

create_table(Header, Rows) ->
    {name, Name} = lists:keyfind(name, 1, Header),
    {type, Type} = lists:keyfind(type, 1, Header),
    {protection, Protection} = lists:keyfind(protection, 1, Header),
    {named_table, Named} = lists:keyfind(named_table, 1, Header),
    {keypos, Keypos} = lists:keyfind(keypos, 1, Header),
    {size, _} = lists:keyfind(size, 1, Header),
    true = is_atom(Name),
    true = lists:member(Type, [set, ordered_set, bag, duplicate_bag]),
    true = lists:member(Protection, [private, protected, public]),
    true = is_integer(Keypos) andalso Keypos > 0,
    Options = case Named of
        true -> [named_table, Type, Protection, {keypos, Keypos}];
        false -> [Type, Protection, {keypos, Keypos}]
    end,
    case try {ok, ets:new(Name, Options)} catch error:badarg -> {error, cannot_create_table} end of
        {ok, Table} ->
            try ets:insert(Table, Rows) of
                true -> {ok, Table}
            catch _:_ -> ets:delete(Table), {error, badfile}
            end;
        Error -> Error
    end.

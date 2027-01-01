%% The ets calls that are defined in Erlang over the table primitives the
%% compiler resolves natively (new, insert, lookup, select, ...).
-module(ets).
-export([all/0, whereis/1,
         lookup_element/3, lookup_element/4,
         match/2, match_object/2, delete_object/2, match_delete/2, take/2,
         select/2, select_delete/2, select_replace/2,
         foldl/3, foldr/3, safe_fixtable/2,
         update_counter/4,
         select/3, select/1, select_count/2,
         match_spec_compile/1, match_spec_run/2, fun2ms/1,
         tab2file/2, file2tab/1]).

fun2ms(_) -> erlang:error(badarg).

tab2file(Table, File) -> nera_ets_file:write(Table, File).

file2tab(File) -> nera_ets_file:read(File).

all() -> nera_internal:ets_all().

whereis(Name) when is_atom(Name) ->
    case ets:info(Name, name) of
        undefined -> undefined;
        _ -> Name
    end;
whereis(_) -> erlang:error(badarg).

lookup_element(Table, Key, Pos) when is_integer(Pos), Pos >= 1 ->
    case ets:lookup(Table, Key) of
        [] -> erlang:error(badarg);
        Objects -> elements(Table, Objects, Pos)
    end;
lookup_element(_, _, _) -> erlang:error(badarg).

lookup_element(Table, Key, Pos, Default) when is_integer(Pos), Pos >= 1 ->
    case ets:lookup(Table, Key) of
        [] -> Default;
        Objects -> elements(Table, Objects, Pos)
    end;
lookup_element(_, _, _, _) -> erlang:error(badarg).

%% Sets hold one object per key; bags hold a list of them.
elements(Table, Objects, Pos) ->
    case ets:info(Table, type) of
        Type when Type =:= bag; Type =:= duplicate_bag -> [element(Pos, O) || O <- Objects];
        _ -> element(Pos, hd(Objects))
    end.

%% Patterns run in Erlang over a snapshot: the native engine takes only flat
%% heads without guards. A bound key narrows the snapshot to one lookup.
candidates(Table, Pattern) ->
    Pos = ets:info(Table, keypos),
    case is_integer(Pos) andalso is_tuple(Pattern) andalso tuple_size(Pattern) >= Pos of
        true ->
            Key = element(Pos, Pattern),
            case nera_ms:is_bound(Key) of
                true -> ets:lookup(Table, Key);
                false -> snapshot(Table)
            end;
        false -> snapshot(Table)
    end.

%% tab2list/1 of a deleted table is empty; select and match raise badarg.
snapshot(Table) ->
    case ets:info(Table, type) of
        undefined -> erlang:error(badarg);
        _ -> ets:tab2list(Table)
    end.

%% The native engine takes flat heads without guards and raises badarg for
%% anything else, an invalid table, a refused access or a bad specification
%% included. Those calls run again over a snapshot through nera_ms, the
%% matcher match_object uses, which also raises badarg for what it cannot take.
match(Table, Pattern) ->
    try nera_internal:ets_match_flat(Table, Pattern)
    catch error:badarg -> nera_ms:run([{Pattern, [], ['$$']}], candidates(Table, Pattern))
    end.

select(Table, Spec) ->
    try nera_internal:ets_select_flat(Table, Spec)
    catch error:badarg ->
        ok = nera_ms:validate(Spec),
        nera_ms:run(Spec, snapshot(Table))
    end.

select_delete(Table, Spec) ->
    try nera_internal:ets_select_delete_flat(Table, Spec)
    catch error:badarg ->
        true = nera_internal:ets_access(Table, write),
        ok = nera_ms:validate(Spec),
        Deleted = [O || O <- snapshot(Table), nera_ms:run_one(Spec, O) =:= {ok, true}],
        lists:foreach(fun(O) -> ets:delete_object(Table, O) end, Deleted),
        length(Deleted)
    end.

select_replace(Table, Spec) ->
    true = nera_internal:ets_access(Table, write),
    Type = ets:info(Table, type),
    Keypos = ets:info(Table, keypos),
    case Type of
        undefined -> erlang:error(badarg);
        bag -> erlang:error(badarg);
        _ -> ok
    end,
    ok = nera_ms:validate(Spec),
    case valid_replacements(Spec, Keypos) of
        true -> lists:sum([replace_one(Table, Spec, Row, Type, Keypos) || Row <- snapshot(Table)]);
        false -> erlang:error(badarg)
    end.

valid_replacements([], _) -> true;
valid_replacements([{_, _, ['$_']} | Rest], Keypos) -> valid_replacements(Rest, Keypos);
valid_replacements([{Head, _, [{Result}]} | Rest], Keypos)
  when is_tuple(Head), is_tuple(Result), tuple_size(Head) >= Keypos, tuple_size(Result) >= Keypos ->
    key_preserved(element(Keypos, Head), element(Keypos, Result)) andalso valid_replacements(Rest, Keypos);
valid_replacements(_, _) -> false.

key_preserved('_', _) -> false;
key_preserved(Pattern, {const, Value}) -> nera_ms:is_bound(Pattern) andalso Pattern =:= Value;
key_preserved(Pattern, {Value}) when is_tuple(Pattern), is_tuple(Value) ->
    key_list(tuple_to_list(Pattern), tuple_to_list(Value));
key_preserved([P | Ps], [V | Vs]) -> key_preserved(P, V) andalso key_preserved(Ps, Vs);
key_preserved(Pattern, Value) when is_tuple(Pattern); is_tuple(Value) -> false;
key_preserved(Pattern, Value) -> Pattern =:= Value.

key_list([], []) -> true;
key_list([P | Ps], [V | Vs]) -> key_preserved(P, V) andalso key_list(Ps, Vs);
key_list(_, _) -> false.

replace_one(Table, Spec, Row, Type, Keypos) ->
    case nera_ms:run_one(Spec, Row) of
        nomatch -> 0;
        {ok, New} ->
            case nera_internal:ets_replace_if_equal(Table, Row, New) of
                true -> 1;
                false when Type =:= duplicate_bag -> 0;
                false ->
                    case ets:lookup(Table, element(Keypos, Row)) of
                        [Current] -> replace_one(Table, Spec, Current, Type, Keypos);
                        [] -> 0
                    end
            end
    end.

match_object(Table, Pattern) ->
    [O || O <- candidates(Table, Pattern), nera_ms:matches(Pattern, O)].

match_delete(Table, Pattern) ->
    true = nera_internal:ets_access(Table, write),
    lists:foreach(fun(O) -> ets:delete_object(Table, O) end, match_object(Table, Pattern)),
    true.

delete_object(Table, Object) when is_tuple(Object) ->
    true = nera_internal:ets_access(Table, write),
    Key = element(ets:info(Table, keypos), Object),
    case ets:info(Table, type) of
        Type when Type =:= bag; Type =:= duplicate_bag ->
            Rest = [O || O <- ets:lookup(Table, Key), O =/= Object],
            ets:delete(Table, Key),
            lists:foreach(fun(O) -> ets:insert(Table, O) end, Rest);
        _ ->
            case ets:lookup(Table, Key) of
                [Object] -> ets:delete(Table, Key);
                _ -> ok
            end
    end,
    true;
delete_object(_, _) -> erlang:error(badarg).

%% Looks the key up and then deletes it, so two processes taking the same key
%% at once can both receive its object.
take(Table, Key) ->
    Objects = ets:lookup(Table, Key),
    ets:delete(Table, Key),
    Objects.

%% Folds over a snapshot, so the table may change during the fold.
foldl(Fun, Acc, Table) when is_function(Fun, 2) -> lists:foldl(Fun, Acc, ets:tab2list(Table));
foldl(_, _, _) -> erlang:error(badarg).

foldr(Fun, Acc, Table) when is_function(Fun, 2) -> lists:foldr(Fun, Acc, ets:tab2list(Table));
foldr(_, _, _) -> erlang:error(badarg).

%% Traversals run over snapshots, so there is nothing to fix.
safe_fixtable(Table, Fix) when is_boolean(Fix) ->
    nera_internal:ets_access(Table, read);
safe_fixtable(_, _) -> erlang:error(badarg).

update_counter(Table, Key, Incr, Default) when is_tuple(Default) ->
    ets:insert_new(Table, Default),
    ets:update_counter(Table, Key, Incr);
update_counter(_, _, _, _) -> erlang:error(badarg).

%% Continuations carry the rest of a snapshot taken by the first call.
select(Table, Spec, Limit) when is_integer(Limit), Limit >= 1 ->
    chunk(ets:select(Table, Spec), Limit);
select(_, _, _) -> erlang:error(badarg).

select({nera_select, Rest, Limit}) -> chunk(Rest, Limit);
select(_) -> erlang:error(badarg).

chunk([], _) -> '$end_of_table';
chunk(Rows, Limit) when length(Rows) =< Limit -> {Rows, '$end_of_table'};
chunk(Rows, Limit) ->
    {Head, Tail} = lists:split(Limit, Rows),
    {Head, {nera_select, Tail, Limit}}.

%% The specification's bodies must return true for the objects to count.
select_count(Table, Spec) ->
    length([true || true <- nera_ms:run(Spec, ets:tab2list(Table))]).

%% A compiled specification is the specification itself, tagged.
match_spec_compile(Spec) when is_list(Spec) ->
    nera_ms:run(Spec, []),
    {nera_match_spec, Spec};
match_spec_compile(_) -> erlang:error(badarg).

match_spec_run(Objects, {nera_match_spec, Spec}) when is_list(Objects) -> nera_ms:run(Spec, Objects);
match_spec_run(_, _) -> erlang:error(badarg).

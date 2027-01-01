%% EXPECT: ets_table_identity_ok
%% OTP 29 compatibility: absent tables are errors, a non-owner cannot give
%% a table away, and a named table's identifier does not follow name reuse.
-module(ets_table_identity).
-export([test/0, test/1]).

test() -> test(integer).

%% OTP 29 runs the same cases with test(reference).
test(IdType) ->
    Name = session_cache,
    Tab = ets:new(session_by_token, [ordered_set, public]),
    true = ets:delete(Tab),
    Missing = bad_table_answers(missing, Name),
    Deleted = bad_table_answers(deleted, Tab),
    Identity = outcome(fun () -> named_table_identity(Name, IdType)
            end),
    Transfer = outcome(fun () -> give_away_requires_owner(session_handoff_cache)
            end),
    {[], [], ok, ok} = {Missing, Deleted, Identity, Transfer},
    io:format("ets_table_identity_ok~n"),
    ok.

bad_table_answers(Kind, Table) ->
    Key = login_token,
    Row = {Key, active},
    Fold = fun (_, Acc) -> Acc
        end,
    Spec = [{{Key, '_'}, [], [true]}],
    Ops =
        [
            {lookup, [Table, Key]},
            {lookup_element, [Table, Key, 2, expired]},
            {delete, [Table, Key]},
            {delete, [Table]},
            {delete_all_objects, [Table]},
            {update_element, [Table, Key, {2, expired}]},
            {member, [Table, Key]},
            {insert_new, [Table, Row]},
            {take, [Table, Key]},
            {tab2list, [Table]},
            {foldl, [Fold, [], Table]},
            {foldr, [Fold, [], Table]},
            {select_count, [Table, Spec]},
            {first, [Table]},
            {last, [Table]},
            {next, [Table, Key]},
            {prev, [Table, Key]}
        ],
    undefined = ets:info(Table),
    undefined = ets:info(Table, name),
    [{Kind, Op, length(Args), Result} ||
        {Op, Args} <- Ops,
        Result <- [attempt(fun () -> apply(ets, Op, Args)
                end)],
        Result =/= badarg].

named_table_identity(Name, IdType) ->
    undefined = ets:whereis(Name),
    Unnamed = ets:new(Name, []),
    undefined = ets:whereis(Name),
    true = ets:delete(Unnamed),
    Name = ets:new(Name, [named_table, private]),
    Id = ets:whereis(Name),
    IdType = identifier_type(Id),
    Id = invoke(ets, whereis, [Name]),
    true = ets:insert(Name, {login_token, active}),
    [{login_token, active}] = ets:lookup(Id, login_token),
    Owner = self(),
    spawn(fun () -> Owner ! {private_read, attempt(fun () -> ets:lookup(Id, login_token)
                    end)}
        end),
    receive
        {private_read, Read} -> badarg = Read
    end,
    badarg = attempt(fun () -> ets:whereis(Id)
            end),
    true = ets:delete(Name),
    undefined = ets:whereis(Name),
    Name = ets:new(Name, [named_table, private]),
    true = ets:whereis(Name) =/= Id,
    true = ets:insert(Name, {login_token, renewed}),
    badarg = attempt(fun () -> ets:lookup(Id, login_token)
            end),
    [{login_token, renewed}] = ets:lookup(Name, login_token),
    true = ets:delete(Name),
    ok.

identifier_type(Id) when is_integer(Id) -> integer;
identifier_type(Id) when is_reference(Id) -> reference;
identifier_type(_) -> invalid.

give_away_requires_owner(Name) ->
    Name = ets:new(Name, [named_table, public]),
    Owner = self(),
    Recipient = spawn(fun () ->
                receive
                    {'ETS-TRANSFER', Name, Owner, session_handoff} ->
                        NewOwner = ets:info(Name, owner),
                        true = ets:delete(Name),
                        Owner ! {transferred, NewOwner}
                end
            end),
    Deleted = ets:new(closed_session_cache, []),
    true = ets:delete(Deleted),
    Missing = attempt(fun () -> ets:give_away(Deleted, Recipient, session_handoff)
            end),
    spawn(fun () ->
            Result = attempt(fun () -> ets:give_away(Name, Recipient, session_handoff)
                    end),
            Owner ! {non_owner, Result}
        end),
    NonOwner = receive
            {non_owner, Answer} -> Answer
        end,
    {badarg, badarg, Owner} = {Missing, NonOwner, ets:info(Name, owner)},
    true = ets:give_away(ets:whereis(Name), Recipient, session_handoff),
    receive
        {transferred, Recipient} -> ok
    end.

attempt(Fun) ->
    try
        {returned, Fun()}
    catch
        error:badarg -> badarg
    end.

outcome(Fun) ->
    try
        Fun()
    catch
        error:Reason -> {error, Reason}
    end.

invoke(Module, Function, Args) -> apply(Module, Function, Args).

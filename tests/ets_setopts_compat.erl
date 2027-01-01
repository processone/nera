-module(ets_setopts_compat).
-export([test/0]).

test() ->
    Parent = self(),
    Owner = spawn(fun() ->
        Table = ets:new(inherited, [set, public]),
        true = ets:insert(Table, {key, value}),
        Parent ! {table, self(), Table},
        receive configure -> ok end,
        true = ets:setopts(Table, {heir, Parent, {gift, 42}}),
        Parent ! configured
    end),
    receive {table, Owner, Table} ->
        badarg = try ets:setopts(Table, {heir, none}) of _ -> unexpected catch error:badarg -> badarg end,
        Owner ! configure,
        receive configured -> ok end,
        receive {'ETS-TRANSFER', Table, Owner, {gift, 42}} -> ok end,
        Parent = ets:info(Table, owner),
        [{key, value}] = ets:lookup(Table, key),
        true = ets:setopts(Table, {heir, none}),
        true = ets:setopts(Table, []),
        true = apply(ets, setopts, [Table, [{heir, none}]]),
        none = ets:info(Table, heir),
        badarg = try ets:setopts(Table, [{heir, none}, {heir, none}]) of _ -> unexpected catch error:badarg -> badarg end,
        badarg = try ets:setopts(Table, [{keypos, 2}]) of _ -> unexpected catch error:badarg -> badarg end,
        true = ets:delete(Table),
        badarg = try ets:setopts(Table, {heir, none}) of _ -> unexpected catch error:badarg -> badarg end
    end,
    ok.

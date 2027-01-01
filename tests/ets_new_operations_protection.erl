%% EXPECT: ets_new_operations_protection_ok
%% NERA-743: new ETS operations obey OTP's table protection and option order.
-module(ets_new_operations_protection).
-export([test/0]).

test() ->
    Public = ets:new(protection_public, [ordered_set, public, protected]),
    Private = ets:new(protection_private, [private, protected]),
    Protected = ets:new(protection_protected, [protected]),
    public = ets:info(Public, protection),
    private = ets:info(Private, protection),
    true = ets:insert(Public, {a, 1}),
    true = ets:insert(Private, {a, 1}),
    true = ets:insert(Protected, {a, 1}),
    Spec = [{{'$1', '$2'}, [], [{{'$1', 9}}]}],
    NoMatch = [{{missing, '$1'}, [], [{{missing, 9}}]}],
    {ok, 1} = elsewhere(fun() -> ets:select_replace(Public, Spec) end),
    {error, badarg} = elsewhere(fun() -> ets:select_replace(Protected, Spec) end),
    {error, badarg} = elsewhere(fun() -> ets:select_replace(Protected, NoMatch) end),
    {error, badarg} = elsewhere(fun() -> ets:select_replace(Private, Spec) end),
    {error, badarg} = elsewhere(fun() -> ets:setopts(Public, {heir, none}) end),
    true = ets:setopts(Public, {heir, none}),
    File = "ets_new_operations_protection_" ++ os:getpid(),
    {ok, {error, badtab}} = elsewhere(fun() -> ets:tab2file(Private, File) end),
    {error, enoent} = file:read_file(File),
    ok = ets:tab2file(Protected, File),
    {ok, Copy} = ets:file2tab(File),
    [{a, 1}] = ets:tab2list(Copy),
    ok = file:delete(File),
    [true = ets:delete(T) || T <- [Public, Private, Protected, Copy]],
    io:format("ets_new_operations_protection_ok~n"),
    ok.

elsewhere(Fun) ->
    Parent = self(),
    spawn(fun() -> Parent ! {result, try {ok, Fun()} catch C:R -> {C, R} end} end),
    receive {result, Result} -> Result end.

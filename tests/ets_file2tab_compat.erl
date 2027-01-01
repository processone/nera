%% EXPECT: ets_file2tab_compat_ok
%% OTP 29 restores tables from named-node dumps without restoring the old owner or heir.
-module(ets_file2tab_compat).
-export([test/0]).

test() ->
    check_dump("tests/ets_fixtures/otp29-table.ets"),
    check_dump("tests/ets_fixtures/otp29-named-node-table.ets"),
    {error, {read_error, {file_error, "tests/ets_fixtures/missing.ets", enoent}}} =
        ets:file2tab("tests/ets_fixtures/missing.ets"),
    io:format("ets_file2tab_compat_ok~n"),
    ok.

check_dump(Path) ->
    {ok, Table} = ets:file2tab(Path),
    nera_sample = ets:info(Table, name),
    set = ets:info(Table, type),
    1 = ets:info(Table, keypos),
    Self = self(),
    Self = ets:info(Table, owner),
    none = ets:info(Table, heir),
    [{alpha, 42}] = ets:lookup(Table, alpha),
    [{beta, <<"value">>}] = ets:lookup(Table, beta),
    true = ets:delete(Table).

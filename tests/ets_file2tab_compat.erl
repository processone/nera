-module(ets_file2tab_compat).
-export([test/0]).

test() ->
    %% A dump made by OTP includes a reference in its metadata header.
    {ok, Table} = ets:file2tab("tests/ets_fixtures/otp29-table.ets"),
    nera_sample = ets:info(Table, name),
    set = ets:info(Table, type),
    1 = ets:info(Table, keypos),
    [{alpha, 42}] = ets:lookup(Table, alpha),
    [{beta, <<"value">>}] = ets:lookup(Table, beta),
    true = ets:delete(Table),
    {error, {read_error, {file_error, "tests/ets_fixtures/missing.ets", enoent}}} =
        ets:file2tab("tests/ets_fixtures/missing.ets"),
    ok.

%% SCRATCH_CWD
-module(ets_tab2file_compat).
-export([test/0]).

test() ->
    Table = ets:new(archive, [ordered_set, {keypos, 2}, public]),
    true = ets:insert(Table, [{first, alpha, 7}, {second, beta, <<"data">>}]),
    ok = ets:tab2file(Table, "ets_tab2file_compat.ets"),
    {ok, <<1, 2, 3, 4, 99, 88, 77, 11, Rest/binary>>} = file:read_file("ets_tab2file_compat.ets"),
    true = byte_size(Rest) > 0,
    ok = file:delete("ets_tab2file_compat.ets"),
    true = ets:delete(Table),
    {error, badtab} = ets:tab2file(Table, "ets_tab2file_compat.ets"),
    ok.

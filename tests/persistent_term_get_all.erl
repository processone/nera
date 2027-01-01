-module(persistent_term_get_all).
-export([test/0]).

test() ->
    Key = {nera_get_all, <<"configuration">>},
    Value = #{limits => [2, 5], enabled => true},
    ok = persistent_term:put(nera_get_all, first),
    ok = persistent_term:put(Key, Value),
    Pairs = persistent_term:get(),
    {nera_get_all, first} = lists:keyfind(nera_get_all, 1, Pairs),
    {Key, Value} = lists:keyfind(Key, 1, Pairs),
    ok = persistent_term:put(Key, updated),
    {Key, updated} = lists:keyfind(Key, 1, persistent_term:get()),
    true = persistent_term:erase(Key),
    false = lists:keyfind(Key, 1, persistent_term:get()),
    true = persistent_term:erase(nera_get_all),
    {Writer, Ref} = spawn_monitor(fun() ->
        persistent_term:put({session_config, list_to_binary("storage")}, [enabled, 4096])
    end),
    receive {'DOWN', Ref, process, Writer, normal} -> ok end,
    StoredKey = {session_config, <<"storage">>},
    {StoredKey, [enabled, 4096]} = lists:keyfind(StoredKey, 1, persistent_term:get()),
    true = persistent_term:erase(StoredKey),
    ok.

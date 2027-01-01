-module(erlang_is_builtin_compat).
-export([test/0]).

test() ->
    true = erlang:is_builtin(erlang, length, 1),
    true = erlang:is_builtin(lists, member, 2),
    true = erlang:is_builtin(maps, get, 2),
    false = erlang:is_builtin(lists, map, 2),
    false = erlang:is_builtin(nera_missing_code_fixture, missing, 1),
    false = erlang:is_builtin(erlang, length, -1),
    false = erlang:is_builtin(erlang, length, 256),
    try erlang:is_builtin(erlang, length, 1 bsl 59) of
        _ -> erlang:error(expected_badarg)
    catch
        error:badarg -> ok
    end,
    try erlang:is_builtin(42, length, 1) of
        _ -> erlang:error(expected_badarg)
    catch
        error:badarg -> ok
    end.

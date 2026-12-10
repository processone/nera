%% EXPECT: lists_delete_ok
%% Regression: the documented lists:delete/2 must build natively and match OTP 29.
-module(lists_delete).
-export([test/0]).

test() ->
    [a, c, b] = lists:delete(b, [a, b, c, b]),
    [1.0, c] = lists:delete(1, [1.0, 1, c]),
    [{id, 1.0}, keep] = lists:delete({id, 1}, [{id, 1.0}, {id, 1}, keep]),
    [a, c] = lists:delete(b, [a, c]),
    [] = lists:delete(b, []),
    tail = lists:delete(b, [b | tail]),
    [a, c | tail] = lists:delete(b, [a, b, c | tail]),
    function_clause = delete_error(not_a_list),
    function_clause = delete_error([a | tail]),
    Prefix = lists:duplicate(20000, pending),
    Prefix = lists:delete(done, Prefix ++ [done]),
    io:format("lists_delete_ok~n"),
    ok.

delete_error(List) ->
    try lists:delete(b, List) of
        Value -> {unexpected_return, Value}
    catch
        error:Reason -> Reason
    end.

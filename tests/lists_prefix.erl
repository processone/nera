%% EXPECT: lists_prefix_ok
%% NERA-372: native property discovery and lists:prefix/2 semantics from OTP.
-module(lists_prefix).
-export([test/0, prop_split/0]).

prop_split() -> true.

test() ->
    Exports = ?MODULE:module_info(exports),
    [prop_split] = [Name || {Name, 0} <- Exports,
                           lists:prefix("prop_", atom_to_list(Name))],
    true = lists:prefix("prop_", "prop_"),
    true = lists:prefix([], "prop_split"),
    true = lists:prefix([], []),
    false = lists:prefix("prop_split", "prop_"),
    false = lists:prefix("prop_split", "prop_sort"),
    true = lists:prefix([{http, [1]}], [{http, [1]}, end_of_headers]),
    false = lists:prefix([{http, [1]}], [{http, [1.0]}, end_of_headers]),
    false = lists:prefix([0.0], [-0.0]),

    true = lists:prefix([], [header | incomplete]),
    true = lists:prefix([header], [header, value | incomplete]),
    false = lists:prefix([trailer], [header | incomplete]),
    false = lists:prefix([header | incomplete], []),
    ok = expect_function_clause([header], [header | incomplete]),
    ok = expect_function_clause([header | incomplete], [header, value]),
    ok = expect_function_clause(invalid, []),
    ok = expect_function_clause([], invalid),
    io:format("lists_prefix_ok~n"),
    ok.

expect_function_clause(Prefix, List) ->
    try lists:prefix(Prefix, List) of
        Result -> erlang:error({expected_function_clause, Result})
    catch
        error:function_clause -> ok
    end.

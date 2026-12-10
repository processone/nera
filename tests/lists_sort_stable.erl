%% EXPECT: lists_sort_stable_ok
%% Run unchanged with Nera and BEAM. lists:sort/1 and lists:sort/2 keep
%% elements that compare equal in their input order, as on BEAM. Natively,
%% sorting records by one field reordered the records whose field was equal,
%% and 1 and 1.0 (equal, not identical) came out in another order.
%% lists:usort/1 keeps the first of the elements that compare equal, so it
%% relies on that order.
-module(lists_sort_stable).
-export([test/0]).

test() ->
    ByKey = fun({A, _}, {B, _}) -> A =< B end,
    check2(ByKey, [{2, a}, {1, x}, {1, y}, {1, z}],
                  [{1, x}, {1, y}, {1, z}, {2, a}]),
    check1([1.0, 2, 1, 1.0, 0, 1], [0, 1.0, 1, 1.0, 1, 2]),
    check2(fun(A, B) -> A =< B end, [3, 1.0, 1, a, 2], [1.0, 1, 2, 3, a]),
    %% Descending order by key keeps equal keys in input order too.
    check2(fun({A, _}, {B, _}) -> A >= B end,
           [{1, a}, {2, b}, {1, c}, {2, d}, {3, e}],
           [{3, e}, {2, b}, {2, d}, {1, a}, {1, c}]),
    %% Equal elements nested in lists and tuples.
    check1([[1], [0], [1.0], [1]], [[0], [1], [1.0], [1]]),
    check1([{a, 1.0}, {a, 1}, {a, 0}, {a, 1.0}],
           [{a, 0}, {a, 1.0}, {a, 1}, {a, 1.0}]),
    checku([1, 1.0, 1, 2.0, 2], [1, 2.0]),
    checku([[1.0], {a, 1}, [1], {a, 1.0}, [1.0]], [{a, 1}, [1.0]]),
    exhaustive(0),
    %% Independent bucket oracle over a long input: no sorting helper
    %% supplies the expectations.
    Long = [{I rem 7, I} || I <- lists:seq(2000, 1, -1)],
    check2(ByKey, Long,
           [{K, I} || K <- lists:seq(0, 6), {Key, I} <- Long, Key == K]),
    LongNumbers = [number(I rem 5, I) || I <- lists:seq(1, 2001)],
    check1(LongNumbers,
           [X || K <- lists:seq(0, 4), X <- LongNumbers, X == K]),
    checku(LongNumbers, [first_equal(K, LongNumbers) || K <- lists:seq(0, 4)]),
    io:format("lists_sort_stable_ok~n"),
    ok.

%% Every list of keys 0..2 of lengths 0..6, as tagged tuples for sort/2 and
%% as integers and floats that compare equal for sort/1 and usort/1.
exhaustive(7) -> ok;
exhaustive(N) ->
    lists:foreach(fun(Keys) ->
        Tagged = lists:zip(Keys, lists:seq(1, N)),
        check2(fun({A, _}, {B, _}) -> A =< B end, Tagged,
               [{K, I} || K <- [0, 1, 2], {Key, I} <- Tagged, Key == K]),
        Numbers = [number(K, I) || {K, I} <- Tagged],
        check1(Numbers, [X || K <- [0, 1, 2], X <- Numbers, X == K]),
        checku(Numbers, [first_equal(K, Numbers) || K <- [0, 1, 2],
                                                    lists:member(K, Keys)])
    end, key_lists(N)),
    exhaustive(N + 1).

key_lists(0) -> [[]];
key_lists(N) -> [[K|Rest] || K <- [0, 1, 2], Rest <- key_lists(N - 1)].

number(K, I) when I rem 2 =:= 0 -> K;
number(K, _) -> float(K).

first_equal(K, [X|_]) when X == K -> X;
first_equal(K, [_|Rest]) -> first_equal(K, Rest).

check1(Input0, Expected) ->
    Input = id(Input0),
    true = Expected =:= lists:sort(Input),
    true = Expected =:= apply(lists, sort, [Input]),
    F = fun lists:sort/1,
    true = Expected =:= F(Input),
    Module = id(lists), Function = id(sort),
    true = Expected =:= Module:Function(Input),
    ok.

check2(Fun, Input0, Expected) ->
    Input = id(Input0),
    true = Expected =:= lists:sort(Fun, Input),
    true = Expected =:= apply(lists, sort, [Fun, Input]),
    F = fun lists:sort/2,
    true = Expected =:= F(Fun, Input),
    Module = id(lists), Function = id(sort),
    true = Expected =:= Module:Function(Fun, Input),
    ok.

checku(Input0, Expected) ->
    Input = id(Input0),
    true = Expected =:= lists:usort(Input),
    true = Expected =:= apply(lists, usort, [Input]),
    F = fun lists:usort/1,
    true = Expected =:= F(Input),
    Module = id(lists), Function = id(usort),
    true = Expected =:= Module:Function(Input),
    ok.

id(X) -> X.

%% EXPECT: lists_merge_usort_ok
%% Run unchanged with Nera and BEAM. lists:usort/2, merge/2, merge/3,
%% keymerge/3 and ukeysort/2 build natively and return what OTP 29 returns.
%% Natively, a module calling any of them failed to build ("module `lists`
%% is not available" or "not exported").
-module(lists_merge_usort).
-export([test/0]).

test() ->
    Le = fun(A, B) -> A =< B end,
    ByKey = fun({A, _}, {B, _}) -> A =< B end,
    BySize = fun(A, B) -> tuple_size(A) =< tuple_size(B) end,

    %% The calls that failed to build, with OTP 29's results.
    usort2(Le, [3, 1, 1.0, 2], [1, 2, 3]),
    merge3(Le, [1, 3], [2], [1, 2, 3]),
    merge2([1, 3], [2], [1, 2, 3]),
    ukeysort(1, [{2, a}, {1, b}, {2, c}], [{1, b}, {2, a}]),
    keymerge(1, [{1, a}], [{2, b}], [{1, a}, {2, b}]),

    %% The examples in OTP's lists documentation.
    usort2(BySize, [{a, b, c}, {x, y}, {q, w}], [{x, y}, {a, b, c}]),
    merge3(BySize, [{x, y}, {a, b, c}], [{q, w}], [{x, y}, {q, w}, {a, b, c}]),
    merge2([a, o], [b, x], [a, b, o, x]),
    keymerge(2, [{b, 50}], [{c, 20}, {a, 50}], [{c, 20}, {b, 50}, {a, 50}]),
    ukeysort(2, [{a, 27}, {d, 23}, {e, 23}], [{d, 23}, {a, 27}]),

    %% Of equal elements, a merge takes the first list's before the
    %% second's, 1 and 1.0 included; usort/2 and ukeysort/2 keep the first.
    merge2([1, 2.0], [1.0, 2], [1, 1.0, 2.0, 2]),
    merge2([1.0, 2], [1, 2.0], [1.0, 1, 2, 2.0]),
    merge3(ByKey, [{1, a}, {2, a}], [{1.0, b}, {2, b}],
           [{1, a}, {1.0, b}, {2, a}, {2, b}]),
    keymerge(1, [{1, a}, {2, a}], [{1.0, b}, {2, b}],
             [{1, a}, {1.0, b}, {2, a}, {2, b}]),
    usort2(ByKey, [{2, a}, {1.0, b}, {2.0, c}, {1, d}], [{1.0, b}, {2, a}]),
    ukeysort(1, [{1.0, a}, {1, b}, {0, c}, {1, d}], [{0, c}, {1.0, a}]),
    %% A descending fun.
    usort2(fun(A, B) -> A >= B end, [1, 3, 2, 3.0, 1.0], [3, 2, 1]),
    merge3(fun(A, B) -> A >= B end, [5, 3, 1], [4, 3.0, 2],
           [5, 4, 3, 3.0, 2, 1]),

    %% A list merged with [] comes back unchanged, as on OTP.
    merge2([], [], []),
    merge2([1 | tail], [], [1 | tail]),
    merge2([], [2 | tail], [2 | tail]),
    merge3(Le, [1 | tail], [], [1 | tail]),
    keymerge(1, [], [{1} | tail], [{1} | tail]),
    usort2(Le, [], []),
    usort2(Le, [x], [x]),
    ukeysort(1, [], []),
    %% A single element is returned without reading its key, as on OTP.
    ukeysort(3, [{a}], [{a}]),

    errors(Le),
    exhaustive(0),

    %% Independent bucket oracle over long inputs: no sorting helper
    %% supplies the inputs or the expectations.
    Long1 = [{K, I} || K <- lists:seq(0, 6), I <- lists:seq(1, 300), I rem 7 =/= K],
    Long2 = [{float(K), I} || K <- lists:seq(0, 6), I <- lists:seq(1, 300), I rem 5 =:= 0],
    Merged = [X || K <- lists:seq(0, 6), X <- Long1 ++ Long2, element(1, X) == K],
    merge3(ByKey, Long1, Long2, Merged),
    keymerge(1, Long1, Long2, Merged),
    Mixed = [{(I * 7) rem 11, I} || I <- lists:seq(1, 2000)],
    First = [first_key(K, Mixed) || K <- lists:seq(0, 10)],
    usort2(ByKey, Mixed, First),
    ukeysort(1, Mixed, First),
    io:format("lists_merge_usort_ok~n"),
    ok.

errors(Le) ->
    %% Arguments that are not lists, a non-fun and a bad key position
    %% raise function_clause.
    function_clause = failure(fun() -> lists:merge(foo, [1]) end),
    function_clause = failure(fun() -> lists:merge([1], foo) end),
    function_clause = failure(fun() -> lists:merge(Le, foo, []) end),
    function_clause = failure(fun() -> lists:merge(id(not_a_fun), [1], [2]) end),
    function_clause = failure(fun() -> lists:merge(fun(A) -> A end, [1], [2]) end),
    function_clause = failure(fun() -> lists:usort(Le, foo) end),
    function_clause = failure(fun() -> lists:usort(id(not_a_fun), [2, 1]) end),
    function_clause = failure(fun() -> lists:usort(Le, [2, 1 | foo]) end),
    function_clause = failure(fun() -> lists:keymerge(0, [{1}], [{2}]) end),
    function_clause = failure(fun() -> lists:keymerge(1, foo, [{2}]) end),
    function_clause = failure(fun() -> lists:ukeysort(0, [{1}, {2}]) end),
    function_clause = failure(fun() -> lists:ukeysort(1, [{2}, {1} | foo]) end),
    %% ukeysort/2 tests its list in a case expression, as OTP does.
    {case_clause, foo} = failure(fun() -> lists:ukeysort(1, foo) end),
    %% Once one list runs out, the rest of the other is walked: an
    %% improper tail there raises badarg.
    badarg = failure(fun() -> lists:merge([1], [2 | foo]) end),
    badarg = failure(fun() -> lists:merge([3 | foo], [2]) end),
    badarg = failure(fun() -> lists:merge(Le, [1], [2 | foo]) end),
    badarg = failure(fun() -> lists:keymerge(1, [{1}], [{2} | foo]) end),
    %% A short tuple has no key.
    badarg = failure(fun() -> lists:keymerge(2, [{1}], [{2}]) end),
    badarg = failure(fun() -> lists:ukeysort(2, [{1}, {2}]) end),
    %% A fun that answers neither true nor false.
    {case_clause, maybe_not} =
        failure(fun() -> lists:merge(fun(_, _) -> maybe_not end, [1], [2]) end),
    {case_clause, maybe_not} =
        failure(fun() -> lists:usort(fun(_, _) -> maybe_not end, [1, 2]) end),
    ok.

%% Every list of keys 0..2 of lengths 0..5, as tagged tuples.
exhaustive(6) -> ok;
exhaustive(N) ->
    lists:foreach(fun(Keys) ->
        Tagged = lists:zip(Keys, lists:seq(1, N)),
        Present = [K || K <- [0, 1, 2], lists:member(K, Keys)],
        FirstTagged = [first_key(K, Tagged) || K <- Present],
        usort2(fun({A, _}, {B, _}) -> A =< B end, Tagged, FirstTagged),
        ukeysort(1, Tagged, FirstTagged),
        %% Split the keys into two sorted lists, integers in the first and
        %% floats in the second, and merge them back.
        L1 = [{K, I} || K <- [0, 1, 2], {Key, I} <- Tagged, Key == K, I rem 2 =:= 0],
        L2 = [{float(K), I} || K <- [0, 1, 2], {Key, I} <- Tagged, Key == K, I rem 2 =:= 1],
        Both = [X || K <- [0, 1, 2], X <- L1 ++ L2, element(1, X) == K],
        merge3(fun({A, _}, {B, _}) -> A =< B end, L1, L2, Both),
        keymerge(1, L1, L2, Both),
        Numbers1 = [K || {K, _} <- L1],
        Numbers2 = [K || {K, _} <- L2],
        merge2(Numbers1, Numbers2,
               [X || K <- [0, 1, 2], X <- Numbers1 ++ Numbers2, X == K])
    end, key_lists(N)),
    exhaustive(N + 1).

key_lists(0) -> [[]];
key_lists(N) -> [[K|Rest] || K <- [0, 1, 2], Rest <- key_lists(N - 1)].

first_key(K, [{Key, _} = X | _]) when Key == K -> X;
first_key(K, [_ | Rest]) -> first_key(K, Rest).

%% Each check calls the function directly, through apply/3, through a
%% fun reference and through a module and function held in variables.
usort2(Fun, Input0, Expected) ->
    Input = id(Input0),
    true = Expected =:= lists:usort(Fun, Input),
    true = Expected =:= apply(lists, usort, [Fun, Input]),
    F = fun lists:usort/2,
    true = Expected =:= F(Fun, Input),
    Module = id(lists), Function = id(usort),
    true = Expected =:= Module:Function(Fun, Input),
    ok.

merge2(A0, B0, Expected) ->
    A = id(A0), B = id(B0),
    true = Expected =:= lists:merge(A, B),
    true = Expected =:= apply(lists, merge, [A, B]),
    F = fun lists:merge/2,
    true = Expected =:= F(A, B),
    Module = id(lists), Function = id(merge),
    true = Expected =:= Module:Function(A, B),
    ok.

merge3(Fun, A0, B0, Expected) ->
    A = id(A0), B = id(B0),
    true = Expected =:= lists:merge(Fun, A, B),
    true = Expected =:= apply(lists, merge, [Fun, A, B]),
    F = fun lists:merge/3,
    true = Expected =:= F(Fun, A, B),
    Module = id(lists), Function = id(merge),
    true = Expected =:= Module:Function(Fun, A, B),
    ok.

keymerge(N, A0, B0, Expected) ->
    A = id(A0), B = id(B0),
    true = Expected =:= lists:keymerge(N, A, B),
    true = Expected =:= apply(lists, keymerge, [N, A, B]),
    F = fun lists:keymerge/3,
    true = Expected =:= F(N, A, B),
    Module = id(lists), Function = id(keymerge),
    true = Expected =:= Module:Function(N, A, B),
    ok.

ukeysort(N, Input0, Expected) ->
    Input = id(Input0),
    true = Expected =:= lists:ukeysort(N, Input),
    true = Expected =:= apply(lists, ukeysort, [N, Input]),
    F = fun lists:ukeysort/2,
    true = Expected =:= F(N, Input),
    Module = id(lists), Function = id(ukeysort),
    true = Expected =:= Module:Function(N, Input),
    ok.

failure(F) ->
    try F() of
        Value -> {no_error, Value}
    catch
        error:Reason -> Reason
    end.

id(X) -> X.

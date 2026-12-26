%% Project-owned general balanced sets (no OTP source is vendored), built on
%% gb_trees with every value true. Elements are compared with < and >, as in
%% OTP. The representation is opaque and differs from OTP's.
-module(gb_sets).
-export([new/0, empty/0, singleton/1, is_empty/1, size/1, is_set/1,
         is_element/2, is_member/2, add/2, add_element/2, insert/2,
         delete/2, delete_any/2, del_element/2,
         from_list/1, from_ordset/1, to_list/1, balance/1,
         union/1, union/2, intersection/1, intersection/2,
         difference/2, subtract/2, is_subset/2, is_disjoint/2,
         filter/2, fold/3, smallest/1, largest/1,
         take_smallest/1, take_largest/1,
         iterator/1, iterator_from/2, next/1]).

new() -> gb_trees:empty().
empty() -> gb_trees:empty().
singleton(E) -> gb_trees:insert(E, true, gb_trees:empty()).
is_empty(S) -> gb_trees:is_empty(S).
size(S) -> gb_trees:size(S).

is_set({N, T}) when is_integer(N), N >= 0 -> is_tree(T);
is_set(_) -> false.
is_tree(nil) -> true;
is_tree({_, true, H, L, R}) when is_integer(H) -> is_tree(L) andalso is_tree(R);
is_tree(_) -> false.

is_element(E, S) -> gb_trees:is_defined(E, S).
is_member(E, S) -> gb_trees:is_defined(E, S).

add(E, S) -> gb_trees:enter(E, true, S).
add_element(E, S) -> gb_trees:enter(E, true, S).

%% insert/2 and delete/2 crash when the element is already there or missing.
insert(E, S) -> gb_trees:insert(E, true, S).
delete(E, S) -> gb_trees:delete(E, S).
delete_any(E, S) -> gb_trees:delete_any(E, S).
del_element(E, S) -> gb_trees:delete_any(E, S).

from_list(List) -> from_ordset(lists:usort(List)).
from_ordset(Ordset) -> gb_trees:from_orddict([{E, true} || E <- Ordset]).
to_list(S) -> gb_trees:keys(S).
balance(S) -> gb_trees:balance(S).

union(A, B) -> from_ordset(ordsets:union(to_list(A), to_list(B))).
union(Sets) -> from_ordset(ordsets:union([to_list(S) || S <- Sets])).

intersection(A, B) -> from_ordset(ordsets:intersection(to_list(A), to_list(B))).
intersection([First | Rest]) -> lists:foldl(fun intersection/2, First, Rest).

difference(A, B) -> from_ordset(ordsets:subtract(to_list(A), to_list(B))).
subtract(A, B) -> difference(A, B).

is_subset(A, B) -> ordsets:is_subset(to_list(A), to_list(B)).
is_disjoint(A, B) -> ordsets:is_disjoint(to_list(A), to_list(B)).

filter(Fun, S) when is_function(Fun, 1) ->
    from_ordset([E || E <- to_list(S), Fun(E)]).

fold(Fun, Acc, S) when is_function(Fun, 2) -> lists:foldl(Fun, Acc, to_list(S)).

smallest(S) -> {E, _} = gb_trees:smallest(S), E.
largest(S) -> {E, _} = gb_trees:largest(S), E.
take_smallest(S) -> {E, _, S2} = gb_trees:take_smallest(S), {E, S2}.
take_largest(S) -> {E, _, S2} = gb_trees:take_largest(S), {E, S2}.

iterator(S) -> gb_trees:iterator(S).
iterator_from(E, S) -> gb_trees:iterator_from(E, S).
next(Iter) ->
    case gb_trees:next(Iter) of
        {E, _, Iter2} -> {E, Iter2};
        none -> none
    end.

-module(ordsets).
-export([from_list/1, is_element/2, add_element/2, subtract/2]).
-export([del_element/2, filter/2, fold/3, intersection/1, intersection/2,
         is_disjoint/2, is_set/1, is_subset/2, new/0, size/1, to_list/1,
         union/1, union/2]).

from_list(List) -> lists:usort(List).

is_element(Element, [Head | Tail]) when Head < Element -> is_element(Element, Tail);
is_element(Element, [Head | _]) when Head == Element -> true;
is_element(_, [_ | _]) -> false;
is_element(_, []) -> false.

add_element(Element, [Head | Tail]) when Head < Element ->
    [Head | add_element(Element, Tail)];
add_element(Element, [Head | _] = Set) when Head == Element -> Set;
add_element(Element, Set) -> [Element | Set].

subtract(Left, Right) -> subtract(Left, Right, []).

subtract([], _, Acc) -> lists:reverse(Acc);
subtract(Left, [], Acc) -> lists:reverse(Acc, Left);
subtract([L | Ls], [R | _] = Right, Acc) when L < R ->
    subtract(Ls, Right, [L | Acc]);
subtract([L | _] = Left, [R | Rs], Acc) when L > R ->
    subtract(Left, Rs, Acc);
subtract([_ | Ls], [_ | Rs], Acc) -> subtract(Ls, Rs, Acc).

new() -> [].
size(Set) -> length(Set).
to_list(Set) -> Set.

%% A set is a strictly ascending list under the term order.
is_set(Set) when is_list(Set) -> strictly_ascending(Set);
is_set(_) -> false.
strictly_ascending([A, B | T]) -> A < B andalso strictly_ascending([B | T]);
strictly_ascending(_) -> true.

del_element(Element, [H | T]) when H < Element -> [H | del_element(Element, T)];
del_element(Element, [H | T]) when H == Element -> T;
del_element(_, Set) -> Set.

filter(Fun, Set) when is_function(Fun, 1) -> [E || E <- Set, Fun(E)].

fold(Fun, Acc, Set) when is_function(Fun, 2) -> lists:foldl(Fun, Acc, Set).

union(A, B) -> union(A, B, []).
union([], B, Acc) -> lists:reverse(Acc, B);
union(A, [], Acc) -> lists:reverse(Acc, A);
union([X | As], [Y | _] = Bs, Acc) when X < Y -> union(As, Bs, [X | Acc]);
union([X | _] = As, [Y | Bs], Acc) when X > Y -> union(As, Bs, [Y | Acc]);
union([X | As], [_ | Bs], Acc) -> union(As, Bs, [X | Acc]).

union(Sets) -> lists:foldl(fun(S, Acc) -> union(Acc, S) end, [], Sets).

intersection(A, B) -> intersection(A, B, []).
intersection([], _, Acc) -> lists:reverse(Acc);
intersection(_, [], Acc) -> lists:reverse(Acc);
intersection([X | As], [Y | _] = Bs, Acc) when X < Y -> intersection(As, Bs, Acc);
intersection([X | _] = As, [Y | Bs], Acc) when X > Y -> intersection(As, Bs, Acc);
intersection([X | As], [_ | Bs], Acc) -> intersection(As, Bs, [X | Acc]).

intersection([First | Rest]) -> lists:foldl(fun intersection/2, First, Rest).

is_disjoint(A, B) -> intersection(A, B) =:= [].

is_subset(A, B) -> subtract(A, B) =:= [].

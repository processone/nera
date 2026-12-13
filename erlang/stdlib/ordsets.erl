-module(ordsets).
-export([from_list/1, is_element/2, add_element/2, subtract/2]).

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

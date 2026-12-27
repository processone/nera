%% Sets use exact key equality.
-module(sets).
-export([new/0, from_list/1, to_list/1, size/1, is_element/2,
         add_element/2, del_element/2, union/2, intersection/2, fold/3]).
-export([filter/2, intersection/1, is_disjoint/2, is_set/1, is_subset/2,
         new/1, subtract/2, union/1, is_empty/1]).
new() -> #{}.
from_list(Elements) -> maps:from_keys(Elements, []).
to_list(Set) -> maps:keys(Set).
size(Set) -> maps:size(Set).
is_empty(Set) -> maps:size(Set) =:= 0.
is_element(Element, Set) -> maps:is_key(Element, Set).
add_element(Element, Set) -> maps:put(Element, [], Set).
del_element(Element, Set) -> maps:remove(Element, Set).
union(Left, Right) -> maps:merge(Left, Right).
intersection(Left, Right) -> maps:intersect(Left, Right).
fold(Fun, Acc, Set) -> maps:fold(fun(Key, _, A) -> Fun(Key, A) end, Acc, Set).

%% new/1 takes the same [{version, 1 | 2}] option as OTP; both give this map form.
new(Options) when is_list(Options) ->
    case proplists:get_value(version, Options, 2) of
        V when V =:= 1; V =:= 2 -> #{};
        _ -> erlang:error(badarg, [Options])
    end.
is_set(Set) -> is_map(Set).
filter(Fun, Set) when is_function(Fun, 1) ->
    maps:filter(fun(Key, _) -> Fun(Key) end, Set).
subtract(Left, Right) -> maps:without(maps:keys(Right), Left).
is_subset(Left, Right) -> maps:size(maps:without(maps:keys(Right), Left)) =:= 0.
is_disjoint(Left, Right) -> maps:size(maps:intersect(Left, Right)) =:= 0.
union(Sets) -> lists:foldl(fun(S, Acc) -> maps:merge(Acc, S) end, #{}, Sets).
intersection([First | Rest]) -> lists:foldl(fun maps:intersect/2, First, Rest).

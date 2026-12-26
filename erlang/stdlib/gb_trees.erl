%% Project-owned general balanced trees (no OTP source is vendored).
%%
%% The tree is {Size, Root} with an AVL tree underneath, so lookups, inserts
%% and deletes stay O(log N). Keys are compared with < and > as OTP does, so
%% 1 and 1.0 are the same key. A missing key in get/2, update/3 and delete/2 is
%% a function_clause error, as in OTP. The representation is opaque and differs from
%% OTP's: do not mix trees across the two systems.
-module(gb_trees).
-export([empty/0, is_empty/1, size/1, lookup/2, get/2, is_defined/2,
         insert/3, enter/3, update/3, delete/2, delete_any/2,
         take/2, take_any/2, take_smallest/1, take_largest/1,
         smallest/1, largest/1, from_orddict/1, to_list/1, keys/1, values/1,
         map/2, balance/1, iterator/1, iterator_from/2, next/1]).

empty() -> {0, nil}.

is_empty({0, nil}) -> true;
is_empty({_, _}) -> false.

size({Size, _}) -> Size.

lookup(Key, {_, T}) -> lookup_1(Key, T).

lookup_1(_, nil) -> none;
lookup_1(Key, {K, _, _, L, _}) when Key < K -> lookup_1(Key, L);
lookup_1(Key, {K, _, _, _, R}) when Key > K -> lookup_1(Key, R);
lookup_1(_, {_, V, _, _, _}) -> {value, V}.

get(Key, {_, T}) ->
    case lookup_1(Key, T) of
        {value, V} -> V;
        none -> erlang:error(function_clause, [Key])
    end.

is_defined(Key, {_, T}) -> lookup_1(Key, T) =/= none.

insert(Key, Value, {Size, T}) ->
    case lookup_1(Key, T) of
        none -> {Size + 1, put_1(Key, Value, T)};
        {value, _} -> erlang:error({key_exists, Key})
    end.

enter(Key, Value, {Size, T}) ->
    case lookup_1(Key, T) of
        none -> {Size + 1, put_1(Key, Value, T)};
        {value, _} -> {Size, put_1(Key, Value, T)}
    end.

update(Key, Value, {Size, T}) ->
    case lookup_1(Key, T) of
        none -> erlang:error(function_clause, [Key]);
        {value, _} -> {Size, put_1(Key, Value, T)}
    end.

delete(Key, {Size, T}) ->
    case lookup_1(Key, T) of
        none -> erlang:error(function_clause, [Key]);
        {value, _} -> {Size - 1, del_1(Key, T)}
    end.

delete_any(Key, {Size, T} = Tree) ->
    case lookup_1(Key, T) of
        none -> Tree;
        {value, _} -> {Size - 1, del_1(Key, T)}
    end.

take(Key, {Size, T}) ->
    case lookup_1(Key, T) of
        none -> erlang:error({badkey, Key});
        {value, V} -> {V, {Size - 1, del_1(Key, T)}}
    end.

take_any(Key, {Size, T}) ->
    case lookup_1(Key, T) of
        none -> error;
        {value, V} -> {V, {Size - 1, del_1(Key, T)}}
    end.

take_smallest({Size, T}) ->
    {K, V, T2} = pop_smallest(T),
    {K, V, {Size - 1, T2}}.

take_largest({Size, T}) ->
    {K, V, T2} = pop_largest(T),
    {K, V, {Size - 1, T2}}.

smallest({_, T}) -> smallest_1(T).
smallest_1({K, V, _, nil, _}) -> {K, V};
smallest_1({_, _, _, L, _}) -> smallest_1(L).

largest({_, T}) -> largest_1(T).
largest_1({K, V, _, _, nil}) -> {K, V};
largest_1({_, _, _, _, R}) -> largest_1(R).

to_list({_, T}) -> to_list_1(T, []).
to_list_1(nil, Acc) -> Acc;
to_list_1({K, V, _, L, R}, Acc) -> to_list_1(L, [{K, V} | to_list_1(R, Acc)]).

keys(Tree) -> [K || {K, _} <- to_list(Tree)].
values(Tree) -> [V || {_, V} <- to_list(Tree)].

map(Fun, {Size, T}) when is_function(Fun, 2) -> {Size, map_1(Fun, T)}.
map_1(_, nil) -> nil;
map_1(F, {K, V, H, L, R}) -> {K, F(K, V), H, map_1(F, L), map_1(F, R)}.

%% The input is a sorted list of {Key, Value} with no repeated key.
from_orddict(List) ->
    Size = length(List),
    {T, []} = build(Size, List),
    {Size, T}.

build(0, List) -> {nil, List};
build(N, List) ->
    NL = (N - 1) div 2,
    {L, [{K, V} | Rest]} = build(NL, List),
    {R, Rest2} = build(N - 1 - NL, Rest),
    {node(K, V, L, R), Rest2}.

balance(Tree) -> from_orddict(to_list(Tree)).

%% An iterator is the stack of nodes still to visit, smallest on top.
iterator({_, T}) -> iter_left(T, []).

iter_left(nil, Stack) -> Stack;
iter_left({_, _, _, L, _} = N, Stack) -> iter_left(L, [N | Stack]).

%% Starts at the first entry whose key is >= Key.
iterator_from(Key, {_, T}) -> iter_from(Key, T, []).
iter_from(_, nil, Stack) -> Stack;
iter_from(Key, {K, _, _, _, R}, Stack) when Key > K -> iter_from(Key, R, Stack);
iter_from(Key, {_, _, _, L, _} = N, Stack) -> iter_from(Key, L, [N | Stack]).

next([{K, V, _, _, R} | Stack]) -> {K, V, iter_left(R, Stack)};
next([]) -> none.

%% ---- AVL internals ----------------------------------------------------

h(nil) -> 0;
h({_, _, H, _, _}) -> H.

node(K, V, L, R) -> {K, V, erlang:max(h(L), h(R)) + 1, L, R}.

rebalance(K, V, L, R) ->
    HL = h(L),
    HR = h(R),
    if
        HL > HR + 1 ->
            {LK, LV, _, LL, LR} = L,
            case h(LL) >= h(LR) of
                true -> node(LK, LV, LL, node(K, V, LR, R));
                false ->
                    {MK, MV, _, ML, MR} = LR,
                    node(MK, MV, node(LK, LV, LL, ML), node(K, V, MR, R))
            end;
        HR > HL + 1 ->
            {RK, RV, _, RL, RR} = R,
            case h(RR) >= h(RL) of
                true -> node(RK, RV, node(K, V, L, RL), RR);
                false ->
                    {MK, MV, _, ML, MR} = RL,
                    node(MK, MV, node(K, V, L, ML), node(RK, RV, MR, RR))
            end;
        true -> node(K, V, L, R)
    end.

put_1(Key, Value, nil) -> {Key, Value, 1, nil, nil};
put_1(Key, Value, {K, V, _, L, R}) when Key < K -> rebalance(K, V, put_1(Key, Value, L), R);
put_1(Key, Value, {K, V, _, L, R}) when Key > K -> rebalance(K, V, L, put_1(Key, Value, R));
put_1(Key, Value, {_, _, H, L, R}) -> {Key, Value, H, L, R}.

del_1(Key, {K, V, _, L, R}) when Key < K -> rebalance(K, V, del_1(Key, L), R);
del_1(Key, {K, V, _, L, R}) when Key > K -> rebalance(K, V, L, del_1(Key, R));
del_1(_, {_, _, _, nil, R}) -> R;
del_1(_, {_, _, _, L, nil}) -> L;
del_1(_, {_, _, _, L, R}) ->
    {SK, SV, R2} = pop_smallest(R),
    rebalance(SK, SV, L, R2).

pop_smallest({K, V, _, nil, R}) -> {K, V, R};
pop_smallest({K, V, _, L, R}) ->
    {SK, SV, L2} = pop_smallest(L),
    {SK, SV, rebalance(K, V, L2, R)}.

pop_largest({K, V, _, L, nil}) -> {K, V, L};
pop_largest({K, V, _, L, R}) ->
    {LK, LV, R2} = pop_largest(R),
    {LK, LV, rebalance(K, V, L, R2)}.

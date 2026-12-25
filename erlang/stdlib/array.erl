%% Project-owned functional arrays (no OTP source is vendored): a map from
%% index to value that holds only the entries that differ from the default,
%% so sparse arrays stay small. Get and set are O(log N) in the stored
%% entries; the dense folds and to_list are O(Size). The representation is
%% opaque and differs from OTP's.
-module(array).
-export([new/0, new/1, new/2, is_array/1, size/1, sparse_size/1,
         default/1, is_fix/1, fix/1, relax/1, resize/1, resize/2,
         get/2, set/3, reset/2,
         from_list/1, from_list/2, from_orddict/1, from_orddict/2,
         to_list/1, to_orddict/1, sparse_to_list/1, sparse_to_orddict/1,
         map/2, sparse_map/2, foldl/3, foldr/3, sparse_foldl/3, sparse_foldr/3]).

%% {array, Size, Fixed, Default, Entries}
-define(NEW(Size, Fixed, Default, Entries), {array, Size, Fixed, Default, Entries}).

new() -> new([]).

new(Size) when is_integer(Size), Size >= 0 -> new([{size, Size}]);
new(Options) when is_list(Options) -> new_1(Options, 0, false, undefined);
new(Option) when is_atom(Option); is_tuple(Option) -> new([Option]);
new(Options) -> erlang:error(badarg, [Options]).

new(Size, Options) when is_integer(Size), Size >= 0, is_list(Options) ->
    new([{size, Size} | Options]);
new(Size, Option) when is_integer(Size), Size >= 0 -> new([{size, Size}, Option]);
new(Size, Options) -> erlang:error(badarg, [Size, Options]).

new_1([], Size, Fixed, Default) -> ?NEW(Size, Fixed, Default, #{});
new_1([fixed | T], S, _, D) -> new_1(T, S, true, D);
new_1([{fixed, F} | T], S, _, D) when is_boolean(F) -> new_1(T, S, F, D);
new_1([{default, D} | T], S, F, _) -> new_1(T, S, F, D);
%% Giving a size fixes the array unless a later {fixed, false} says otherwise.
new_1([{size, S} | T], _, _, D) when is_integer(S), S >= 0 -> new_1(T, S, true, D);
new_1([Size | T], _, _, D) when is_integer(Size), Size >= 0 -> new_1(T, Size, true, D);
new_1(Options, _, _, _) -> erlang:error(badarg, [Options]).

is_array(?NEW(S, F, _, E)) when is_integer(S), is_boolean(F), is_map(E) -> true;
is_array(_) -> false.

size(?NEW(Size, _, _, _)) -> Size;
size(Other) -> erlang:error(badarg, [Other]).

%% One past the highest index holding a non-default value.
sparse_size(?NEW(_, _, _, E)) ->
    case maps:keys(E) of
        [] -> 0;
        Keys -> lists:max(Keys) + 1
    end.

default(?NEW(_, _, D, _)) -> D.
is_fix(?NEW(_, F, _, _)) -> F.
fix(?NEW(S, _, D, E)) -> ?NEW(S, true, D, E).
relax(?NEW(S, _, D, E)) -> ?NEW(S, false, D, E).

resize(Array) -> resize(sparse_size(Array), Array).

resize(Size, ?NEW(_, F, D, E)) when is_integer(Size), Size >= 0 ->
    ?NEW(Size, F, D, maps:filter(fun(I, _) -> I < Size end, E));
resize(Size, Array) -> erlang:error(badarg, [Size, Array]).

get(I, ?NEW(S, _, D, E)) when is_integer(I), I >= 0, I < S ->
    maps:get(I, E, D);
get(I, Array) -> erlang:error(badarg, [I, Array]).

set(I, V, ?NEW(S, F, D, E)) when is_integer(I), I >= 0 ->
    case I < S orelse not F of
        true ->
            E2 = case V =:= D of
                     true -> maps:remove(I, E);
                     false -> maps:put(I, V, E)
                 end,
            ?NEW(erlang:max(S, I + 1), F, D, E2);
        false -> erlang:error(badarg, [I, V, ?NEW(S, F, D, E)])
    end;
set(I, V, Array) -> erlang:error(badarg, [I, V, Array]).

reset(I, ?NEW(S, F, D, E)) when is_integer(I), I >= 0 ->
    case I < S orelse not F of
        true -> ?NEW(erlang:max(S, I + 1), F, D, maps:remove(I, E));
        false -> erlang:error(badarg, [I, ?NEW(S, F, D, E)])
    end;
reset(I, Array) -> erlang:error(badarg, [I, Array]).

from_list(List) -> from_list(List, undefined).

from_list(List, Default) when is_list(List) ->
    {Size, E} = lists:foldl(fun(V, {I, Acc}) ->
                                    {I + 1, case V =:= Default of
                                                true -> Acc;
                                                false -> Acc#{I => V}
                                            end}
                            end, {0, #{}}, List),
    ?NEW(Size, false, Default, E);
from_list(List, Default) -> erlang:error(badarg, [List, Default]).

from_orddict(Orddict) -> from_orddict(Orddict, undefined).

from_orddict(Orddict, Default) when is_list(Orddict) ->
    lists:foldl(fun({I, V}, Acc) when is_integer(I), I >= 0 -> set(I, V, Acc);
                   (_, _) -> erlang:error(badarg, [Orddict, Default])
                end, new([{default, Default}]), Orddict);
from_orddict(Orddict, Default) -> erlang:error(badarg, [Orddict, Default]).

to_list(?NEW(S, _, D, E)) -> [maps:get(I, E, D) || I <- lists:seq(0, S - 1)].

to_orddict(?NEW(S, _, D, E)) -> [{I, maps:get(I, E, D)} || I <- lists:seq(0, S - 1)].

sparse_to_list(?NEW(_, _, _, E)) -> [V || {_, V} <- lists:sort(maps:to_list(E))].

sparse_to_orddict(?NEW(_, _, _, E)) -> lists:sort(maps:to_list(E)).

map(Fun, ?NEW(S, F, D, _) = A) when is_function(Fun, 2) ->
    from_orddict_sized([{I, Fun(I, V)} || {I, V} <- to_orddict(A)], S, F, D).

sparse_map(Fun, ?NEW(S, F, D, E)) when is_function(Fun, 2) ->
    ?NEW(S, F, D, maps:fold(fun(I, V, Acc) ->
                                    case Fun(I, V) of
                                        D -> Acc;
                                        New -> Acc#{I => New}
                                    end
                            end, #{}, E)).

from_orddict_sized(Pairs, S, F, D) ->
    ?NEW(S, F, D, lists:foldl(fun({I, V}, Acc) ->
                                      case V =:= D of
                                          true -> Acc;
                                          false -> Acc#{I => V}
                                      end
                              end, #{}, Pairs)).

foldl(Fun, Acc, A) when is_function(Fun, 3) ->
    lists:foldl(fun({I, V}, Ac) -> Fun(I, V, Ac) end, Acc, to_orddict(A)).

foldr(Fun, Acc, A) when is_function(Fun, 3) ->
    lists:foldr(fun({I, V}, Ac) -> Fun(I, V, Ac) end, Acc, to_orddict(A)).

sparse_foldl(Fun, Acc, A) when is_function(Fun, 3) ->
    lists:foldl(fun({I, V}, Ac) -> Fun(I, V, Ac) end, Acc, sparse_to_orddict(A)).

sparse_foldr(Fun, Acc, A) when is_function(Fun, 3) ->
    lists:foldr(fun({I, V}, Ac) -> Fun(I, V, Ac) end, Acc, sparse_to_orddict(A)).

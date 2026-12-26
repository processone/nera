%% Keys use exact equality. The representation is opaque and belongs to Nera.
-module(dict).
-export([new/0, size/1, find/2, fetch/2, is_key/2, store/3, erase/2,
         from_list/1, to_list/1, map/2, filter/2,
         append/3, append_list/3, fetch_keys/1, fold/3, merge/3,
         update/3, update/4, update_counter/3]).
new() -> #{}.
size(D) -> maps:size(D).
find(Key, D) -> maps:find(Key, D).
fetch(Key, D) ->
    case find(Key, D) of
        {ok, Value} -> Value;
        error -> erlang:error(badarg, [Key, D])
    end.
is_key(Key, D) -> maps:is_key(Key, D).
store(Key, Value, D) -> maps:put(Key, Value, D).
erase(Key, D) -> maps:remove(Key, D).
from_list(Pairs) -> maps:from_list(Pairs).
to_list(D) -> maps:to_list(D).
map(Fun, D) when is_function(Fun, 2), is_map(D) -> maps:map(Fun, D).
filter(Fun, D) when is_function(Fun, 2), is_map(D) -> maps:filter(Fun, D).

fetch_keys(D) -> maps:keys(D).
fold(Fun, Acc, D) when is_function(Fun, 3) -> maps:fold(Fun, Acc, D).
update(Key, Fun, D) when is_function(Fun, 1) ->
    case maps:find(Key, D) of
        {ok, V} -> maps:put(Key, Fun(V), D);
        error -> erlang:error(badarg, [Key, D])
    end.
update(Key, Fun, Initial, D) when is_function(Fun, 1) ->
    case maps:find(Key, D) of
        {ok, V} -> maps:put(Key, Fun(V), D);
        error -> maps:put(Key, Initial, D)
    end.
update_counter(Key, Incr, D) when is_number(Incr) ->
    update(Key, fun(V) -> V + Incr end, Incr, D).
append(Key, Value, D) -> update(Key, fun(Old) -> Old ++ [Value] end, [Value], D).
append_list(Key, Values, D) -> update(Key, fun(Old) -> Old ++ Values end, Values, D).
merge(Fun, D1, D2) when is_function(Fun, 3) ->
    maps:fold(fun(K, V2, Acc) ->
                      update(K, fun(V1) -> Fun(K, V1, V2) end, V2, Acc)
              end, D1, D2).

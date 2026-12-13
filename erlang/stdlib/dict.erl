%% Keys use exact equality. The representation is opaque and belongs to Nera.
-module(dict).
-export([new/0, size/1, find/2, fetch/2, is_key/2, store/3, erase/2,
         from_list/1, to_list/1, map/2, filter/2]).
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

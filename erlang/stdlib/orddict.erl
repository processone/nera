-module(orddict).
-export([find/2]).
-export([append/3, append_list/3, erase/2, fetch/2, fetch_keys/1, filter/2,
         fold/3, from_list/1, is_key/2, map/2, merge/3, new/0, size/1,
         store/3, to_list/1, update/3, update/4, update_counter/3]).

find(Key, [{Head, _} | Tail]) when Head < Key -> find(Key, Tail);
find(Key, [{Head, Value} | _]) when Head == Key -> {ok, Value};
find(_, [{_, _} | _]) -> error;
find(_, []) -> error.

%% An orddict is a list of {Key, Value} sorted by key, one entry per key,
%% with keys compared by the term order (1 and 1.0 are the same key).
new() -> [].
size(D) -> length(D).
to_list(D) -> D.
is_key(Key, D) -> find(Key, D) =/= error.

%% A missing key is a function_clause error, as in OTP.
fetch(Key, D) ->
    case find(Key, D) of
        {ok, Value} -> Value;
        error -> erlang:error(function_clause, [Key, D])
    end.

fetch_keys(D) -> [K || {K, _} <- D].

store(Key, Value, [{K, _} = E | Rest]) when K < Key -> [E | store(Key, Value, Rest)];
store(Key, Value, [{K, _} | Rest]) when K == Key -> [{Key, Value} | Rest];
store(Key, Value, Rest) -> [{Key, Value} | Rest].

erase(Key, [{K, _} = E | Rest]) when K < Key -> [E | erase(Key, Rest)];
erase(Key, [{K, _} | Rest]) when K == Key -> Rest;
erase(_, Rest) -> Rest.

from_list(Pairs) -> lists:foldl(fun({K, V}, D) -> store(K, V, D) end, [], Pairs).

append(Key, Value, D) -> update(Key, fun(Old) -> Old ++ [Value] end, [Value], D).

append_list(Key, Values, D) -> update(Key, fun(Old) -> Old ++ Values end, Values, D).

update(Key, Fun, D) when is_function(Fun, 1) ->
    update(Key, Fun, undefined, D, false).
update(Key, Fun, Initial, D) when is_function(Fun, 1) ->
    update(Key, Fun, Initial, D, true).

update(Key, _, _, [], false) -> erlang:error(function_clause, [Key]);
update(Key, _, Initial, [], true) -> [{Key, Initial}];
update(Key, Fun, Initial, [{K, _} = E | Rest], Init) when K < Key ->
    [E | update(Key, Fun, Initial, Rest, Init)];
update(Key, Fun, _, [{K, V} | Rest], _) when K == Key -> [{K, Fun(V)} | Rest];
update(Key, _, _, D, false) -> erlang:error(function_clause, [Key, D]);
update(Key, _, Initial, D, true) -> [{Key, Initial} | D].

update_counter(Key, Incr, D) when is_number(Incr) ->
    update(Key, fun(V) -> V + Incr end, Incr, D).

fold(Fun, Acc, D) when is_function(Fun, 3) ->
    lists:foldl(fun({K, V}, A) -> Fun(K, V, A) end, Acc, D).

map(Fun, D) when is_function(Fun, 2) -> [{K, Fun(K, V)} || {K, V} <- D].

filter(Fun, D) when is_function(Fun, 2) -> [E || {K, V} = E <- D, Fun(K, V)].

merge(Fun, D1, D2) when is_function(Fun, 3) ->
    fold(fun(K, V2, Acc) ->
                 update(K, fun(V1) -> Fun(K, V1, V2) end, V2, Acc)
         end, D1, D2).

-module(orddict).
-export([find/2]).

find(Key, [{Head, _} | Tail]) when Head < Key -> find(Key, Tail);
find(Key, [{Head, Value} | _]) when Head == Key -> {ok, Value};
find(_, [{_, _} | _]) -> error;
find(_, []) -> error.

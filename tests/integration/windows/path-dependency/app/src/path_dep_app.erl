-module(path_dep_app).
-export([start/0]).

start() ->
    io:format("~s~n", [path_dep_lib:message()]).

-module(path_dep_lib).
-export([message/0]).

message() ->
    "loaded from the local library".

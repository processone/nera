%% EXPECT: preproc_file_ok
-module(preproc_file).
-export([test/0]).

-define(INVOKE(Name), ?Name).

%% erlc supplies the source filename, also through a substituting macro.
test() ->
    Path = ?FILE,
    "preproc_file.erl" = filename:basename(Path),
    Path = ?INVOKE(FILE),
    io:format("preproc_file_ok ~ts~n", [Path]),
    ok.

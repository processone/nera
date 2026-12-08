%% EXPECT: ok
%% Cowlib's structured-header and URI-template generators find their JSON files
%% with filelib:wildcard/1 and label cases with filename:basename/1; without
%% them EUnit cancelled both. Expected values were taken from BEAM.
-module(filelib_wildcard).
-export([test/0]).

-define(DIR, "tests/include/wildcard").

test() ->
    [?DIR "/.hidden.json", ?DIR "/number.json", ?DIR "/string.json"] =
        filelib:wildcard(?DIR "/*.json"),
    [?DIR "/serialisation-tests/number.json"] =
        filelib:wildcard(?DIR "/serialisation-tests/*.json"),
    [?DIR "/serialisation-tests/number.json"] =
        filelib:wildcard(?DIR "/*/numbe?.json"),
    [?DIR "/number.json"] = filelib:wildcard("./" ?DIR "//number.json"),
    [?DIR] = filelib:wildcard(?DIR "/"),
    [] = filelib:wildcard(?DIR "/*.JSON"),
    [] = filelib:wildcard(?DIR "/absent.json"),
    [] = filelib:wildcard(?DIR "/absent/*.json"),
    [] = filelib:wildcard(?DIR "/README.md/*"),
    [] = filelib:wildcard(?DIR "/README.md/number.json"),
    {ok, Names} = file:list_dir(?DIR "/serialisation-tests"),
    ["number.json"] = Names,
    {error, enoent} = file:list_dir(?DIR "/absent"),
    {error, enotdir} = file:list_dir(?DIR "/README.md"),

    "number.json" = filename:basename(?DIR "/number.json"),
    <<"number.json">> = filename:basename(<<"deps/number.json">>),
    "deps" = filename:basename("deps/"),
    "" = filename:basename("deps//"),
    <<"deps">> = filename:basename(<<"deps//">>),
    "number" = filename:basename(number),
    io:format("ok~n").

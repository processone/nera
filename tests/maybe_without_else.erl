%% EXPECT: maybe_without_else_ok
-module(maybe_without_else).
-export([test/0]).

%% Erlang's maybe contract returns the first unmatched ?= value when there is no else.
test() ->
    {error, enoent} = read_line(id({error, enoent})),
    <<"header">> = read_line(id({ok, <<"header">>})),
    {continued, {error, eacces}} = read_open_file(id({error, eacces}), id({ok, <<"header">>})),
    {continued, {error, eio}} = read_open_file(id({ok, opened}), id({error, eio})),
    {continued, <<"header">>} = read_open_file(id({ok, opened}), id({ok, <<"header">>})),
    {raised, error, {else_clause, {error, eio}}} = with_else(id({error, eio})),
    io:format("maybe_without_else_ok~n"),
    ok.

read_line(Input) ->
    maybe
        {ok, Line} ?= Input,
        Line
    end.

read_open_file(Open, Read) ->
    try
        Result = maybe
            {ok, opened} ?= Open,
            {ok, Line} ?= Read,
            Line
        end,
        {continued, Result}
    catch Class:Reason ->
        {raised, Class, Reason}
    end.

with_else(Input) ->
    try
        maybe
            {ok, Line} ?= Input,
            Line
        else
            {error, enoent} -> not_found
        end
    catch Class:Reason ->
        {raised, Class, Reason}
    end.

id(Value) -> Value.

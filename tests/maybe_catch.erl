%% EXPECT: maybe_catch_ok
%% A bare catch can start a maybe body and still allow a later ?= to branch to else.
-module(maybe_catch).
-export([test/0]).
-compile(nowarn_deprecated_catch).

test() ->
    Result = maybe catch throw(expired) end,
    expired = Result,
    ready = handle({ok, ready}),
    {failed, closed} = handle({error, closed}),
    io:format("maybe_catch_ok~n"),
    ok.

handle(Reply) ->
    maybe
        catch throw(handled),
        {ok, Value} ?= Reply,
        Value
    else
        {error, Reason} -> {failed, Reason}
    end.

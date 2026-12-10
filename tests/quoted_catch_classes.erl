%% Regression: quoting an exception class must not change which clause matches.
%% EXPECT: quoted_catch_classes_ok
-module(quoted_catch_classes).
-export([test/0]).

test() ->
    {caught, x} = catch_throw(throw, x),
    {caught, badarg} = catch_error(error, badarg),
    {caught, shutdown} = catch_exit(exit, shutdown),
    {other, exit, x} = catch_throw(exit, x),
    {other, throw, badarg} = catch_error(throw, badarg),
    {other, error, shutdown} = catch_exit(error, shutdown),
    io:format("quoted_catch_classes_ok~n"),
    ok.

catch_throw(Class, Reason) ->
    try erlang:raise(Class, Reason, [])
    catch
        'throw':Caught -> {caught, Caught};
        Other:Caught -> {other, Other, Caught}
    end.

catch_error(Class, Reason) ->
    try erlang:raise(Class, Reason, [])
    catch
        'error':Caught -> {caught, Caught};
        Other:Caught -> {other, Other, Caught}
    end.

catch_exit(Class, Reason) ->
    try erlang:raise(Class, Reason, [])
    catch
        'exit':Caught -> {caught, Caught};
        Other:Caught -> {other, Other, Caught}
    end.

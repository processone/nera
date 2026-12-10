%% Regression: an atom other than throw, error or exit is never a catch-all
%% or a throw reason when written as the class of a try/catch clause.
%% EXPECT: nonstandard_catch_classes_ok
-module(nonstandard_catch_classes).
-export([test/0]).

test() ->
    check(foo, fun catch_unquoted/2),
    check(foo, fun catch_quoted/2),
    check('_', fun catch_quoted_underscore/2),
    io:format("nonstandard_catch_classes_ok~n"),
    ok.

check(Reason, Catch) ->
    {throw, Reason} = Catch(throw, Reason),
    {error, Reason} = Catch(error, Reason),
    {exit, Reason} = Catch(exit, Reason).

catch_unquoted(Class, Reason) ->
    try erlang:raise(Class, Reason, [])
    catch
        foo:Caught -> {wrong_handler, Caught};
        Other:Caught -> {Other, Caught}
    end.

catch_quoted(Class, Reason) ->
    try erlang:raise(Class, Reason, [])
    catch
        'foo':Caught -> {wrong_handler, Caught};
        Other:Caught -> {Other, Caught}
    end.

catch_quoted_underscore(Class, Reason) ->
    try erlang:raise(Class, Reason, [])
    catch
        '_':Caught -> {wrong_handler, Caught};
        Other:Caught -> {Other, Caught}
    end.

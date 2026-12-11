%% Regression: an atom other than throw, error or exit is never a catch-all
%% or a throw reason when written as the class of a try/catch clause.
%% EXPECT: nonstandard_catch_classes_ok
-module(nonstandard_catch_classes).
-export([test/0]).

test() ->
    check(foo, fun catch_unquoted/2),
    check(foo, fun catch_quoted/2),
    check('_', fun catch_quoted_underscore/2),
    lists:foreach(
        fun(Reason) ->
            check(Reason, fun catch_bare_keyword_atoms/2),
            check(Reason, fun catch_quoted_keyword_atoms/2)
        end,
        [true, false, module, export, import]
    ),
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

catch_bare_keyword_atoms(Class, Reason) ->
    try erlang:raise(Class, Reason, [])
    catch
        true:Caught -> {wrong_handler, Caught};
        false:Caught -> {wrong_handler, Caught};
        module:Caught -> {wrong_handler, Caught};
        export:Caught -> {wrong_handler, Caught};
        import:Caught -> {wrong_handler, Caught};
        Other:Caught -> {Other, Caught}
    end.

catch_quoted_keyword_atoms(Class, Reason) ->
    try erlang:raise(Class, Reason, [])
    catch
        'true':Caught -> {wrong_handler, Caught};
        'false':Caught -> {wrong_handler, Caught};
        'module':Caught -> {wrong_handler, Caught};
        'export':Caught -> {wrong_handler, Caught};
        'import':Caught -> {wrong_handler, Caught};
        Other:Caught -> {Other, Caught}
    end.

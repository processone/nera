%% EXPECT: hibernate_improper_args_ok
%% erlang:hibernate(Module, Function, Args) raises error:badarg in the caller
%% when Args is not a proper list: a term that is not a list, or a list with an
%% improper tail. The process does not hibernate and the function is not
%% called. This holds for compiled, built-in and unknown functions, a tail
%% call, apply/3 and fun erlang:hibernate/3. A proper list still hibernates.
%% Run this same fixture on native Nera and BEAM.
-module(hibernate_improper_args).
-export([test/0, woke/0, woke/1, woke/2]).

test() ->
    Improper =
        [
            {?MODULE, woke, [a | b]},
            {?MODULE, woke, [a, b | c]},
            {?MODULE, woke, not_a_list},
            {?MODULE, woke, <<>>},
            {erlang, exit, [a | b]},
            {no_such_module, no_such_function, [a | b]}
        ],
    Kinds = [direct, apply, remote_fun],
    [{Kind, MFA, {caught, error, badarg}} = {Kind, MFA, caught(Kind, MFA)} ||
        Kind <- Kinds,
        MFA <- Improper],

    %% Uncaught, the error ends the process that called hibernate/3.
    [{Kind, MFA, {badarg, true}} = {Kind, MFA, uncaught(Kind, MFA)} ||
        Kind <- Kinds,
        MFA <- Improper],

    [{Kind, Args, {woke, Args}} = {Kind, Args, caught(Kind, {?MODULE, woke, Args})} ||
        Kind <- Kinds,
        Args <- [[], [a], [a, b]]],

    io:format("hibernate_improper_args_ok~n"),
    ok.

woke() -> exit({woke, []}).

woke(A) -> exit({woke, [A]}).

woke(A, B) -> exit({woke, [A, B]}).

hibernate(direct, {M, F, Args}) -> erlang:hibernate(M, F, Args);
hibernate(apply, {M, F, Args}) -> apply(erlang, hibernate, [M, F, Args]);
hibernate(remote_fun, {M, F, Args}) ->
    Hibernate = fun erlang:hibernate/3,
    Hibernate(M, F, Args).

caught(Kind, MFA) -> exit_reason(fun () -> exit_when_caught(Kind, MFA)
        end).

exit_when_caught(Kind, MFA) ->
    try
        hibernate(Kind, MFA)
    catch
        Class:Reason -> exit({caught, Class, Reason})
    end.

uncaught(Kind, MFA) ->
    case exit_reason(fun () -> hibernate(Kind, MFA)
        end) of
        {Reason, Stack} -> {Reason, is_list(Stack)};
        Other -> Other
    end.

%% The message wakes a process that did hibernate, so it ends either way.
exit_reason(F) ->
    {Pid, Ref} = spawn_monitor(F),
    Pid ! wake,
    receive
        {'DOWN', Ref, process, Pid, Reason} -> Reason
    after
        5000 -> timeout
    end.

%% EXPECT: apply undef stacktrace ok
%% A call that reaches no function raises undef with a stack trace that starts
%% with the missing call, {Module, Function, Args, []}, then the caller's
%% frames, with a tail caller elided. A process spawned on it exits with
%% {undef, [{Module, Function, Args, []}]}. Native Nera used to leave the
%% missing call off, so the spawned process exited with {undef, []}.
%% Run this unchanged on native Nera and BEAM.
-module(apply_undef_stacktrace).
-export([test/0]).

test() ->
    M = id(no_such_module),
    [{no_such_module, missing, [1, 2], []}, {?MODULE, invoke, 4, _} | _] =
        call(apply, M, missing, [1, 2]),
    [{erlang, no_such_bif, [a], []}, {?MODULE, invoke, 4, _} | _] =
        call(apply, erlang, id(no_such_bif), [a]),
    [{no_such_module, missing, [x], []}, {?MODULE, invoke, 4, _} | _] =
        call(dynamic, M, missing, [x]),
    [{no_such_module, missing, [y], []}, {?MODULE, invoke, 4, _} | _] =
        call(remote_fun, M, missing, [y]),
    [{no_such_module, missing, [z], []}, {?MODULE, invoke, 4, _} | _] =
        call(apply_fun, M, missing, [z]),
    %% apply/3 reaching apply/3 names the inner call.
    [{no_such_module, missing, [w], []}, {?MODULE, invoke, 4, _} | _] =
        call(nested_apply, M, missing, [w]),
    %% A tail call leaves the caller's frame off, as a tail call does.
    [{no_such_module, missing, [t], []}, {?MODULE, call, 4, _} | _] =
        call(tail_apply, M, missing, [t]),
    {Pid, Ref} = spawn_monitor(M, missing, [s]),
    receive
        {'DOWN', Ref, process, Pid, Reason} ->
            {undef, [{no_such_module, missing, [s], []}]} = Reason
    after 5000 -> error(spawn_timeout)
    end,
    io:format("apply undef stacktrace ok~n"),
    ok.

%% The try body is never a tail call, so call/4 stays on the trace.
call(Kind, M, F, Args) ->
    try
        invoke(Kind, M, F, Args)
    of
        Value -> {returned, Value}
    catch
        error:undef:Stacktrace -> Stacktrace
    end.

%% Wrapping the result keeps each call but the last out of tail position.
invoke(apply, M, F, Args) -> {value, apply(M, F, Args)};
invoke(dynamic, M, F, [X]) -> {value, M:F(X)};
invoke(remote_fun, M, F, [X]) ->
    Fun = fun M:F/1,
    {value, Fun(X)};
invoke(apply_fun, M, F, Args) ->
    Fun = fun M:F/1,
    {value, apply(Fun, Args)};
invoke(nested_apply, M, F, Args) -> {value, apply(erlang, apply, [M, F, Args])};
invoke(tail_apply, M, F, Args) -> apply(M, F, Args).

id(X) -> X.

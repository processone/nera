-module(init_restart_compat).
-export([start/0, start/2, stop/1]).

start() ->
    Path = os:getenv("NERA_RESTART_MARKER"),
    case file:read_file(Path) of
        {error, enoent} ->
            ok = file:write_file(Path, os:getpid()),
            persistent_term:put(init_restart_fixture, present),
            true = register(init_restart_fixture, self()),
            init_restart_table = ets:new(init_restart_table, [named_table]),
            ok = application:load({application, a_restart_dependency,
                [{description, "Restart dependency"}, {vsn, "1"},
                 {applications, [kernel, stdlib]},
                 {mod, {?MODULE, {Path, <<"dependency">>}}}]}),
            ok = application:load({application, z_restart_dependent,
                [{description, "Restart dependent"}, {vsn, "1"},
                 {applications, [kernel, stdlib, a_restart_dependency]},
                 {mod, {?MODULE, {Path, <<"dependent">>}}}]}),
            ok = application:start(a_restart_dependency),
            ok = application:start(z_restart_dependent),
            ok = init:restart(),
            receive after infinity -> ok end;
        {ok, Pid} ->
            Pid = list_to_binary(os:getpid()),
            undefined = whereis(init_restart_fixture),
            undefined = ets:info(init_restart_table),
            absent = persistent_term:get(init_restart_fixture, absent),
            {ok, <<"dependentdependency">>} = file:read_file(Path ++ ".stopped"),
            ok = file:delete(Path ++ ".stopped"),
            io:format("restart completed in the original OS process~n"),
            ok = file:delete(Path),
            erlang:halt(0)
    end.

start(_Type, State) ->
    Pid = spawn(fun() -> receive stop -> ok end end),
    {ok, Pid, State}.

stop({Path, Name}) ->
    Stopped = Path ++ ".stopped",
    Contents = case file:read_file(Stopped) of
        {error, enoent} -> Name;
        {ok, Before} -> <<Before/binary, Name/binary>>
    end,
    file:write_file(Stopped, Contents).

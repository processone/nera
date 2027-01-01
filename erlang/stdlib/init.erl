%% Native initialization and command-line access, without emulator flags.
-module(init).
-export([get_plain_arguments/0, get_argument/1, get_arguments/0, get_status/0, stop/0, stop/1, restart/0]).

get_plain_arguments() -> [binary_to_list(A) || A <- nera_internal:program_args()].

get_argument(_Flag) -> error.

get_arguments() -> [].

get_status() -> {started, started}.

stop() -> erlang:halt(0).

stop(Status) -> erlang:halt(Status).

restart() ->
    spawn(fun restart_worker/0),
    ok.

restart_worker() ->
    case catch register('$nera_init_restart', self()) of
        true -> restart_system();
        _ -> ok
    end.

restart_system() ->
    stop_applications([App || {App, _, _} <- application:which_applications()]),
    stop_processes(),
    [persistent_term:erase(Key) || {Key, _} <- persistent_term:get()],
    unregister('$nera_init_restart'),
    nera_internal:restart_entry().

stop_applications([]) -> ok;
stop_applications(Apps) ->
    Ready = [App || App <- Apps, not lists:any(fun(Other) ->
        case application:get_key(Other, applications) of
            {ok, Dependencies} -> lists:member(App, Dependencies);
            undefined -> false
        end
    end, Apps)],
    case Ready of
        [] -> [catch application:stop(App) || App <- Apps], ok;
        _ ->
            [catch application:stop(App) || App <- Ready],
            stop_applications(Apps -- Ready)
    end.

stop_processes() ->
    case [Pid || Pid <- nera_internal:processes(), Pid =/= self()] of
        [] -> ok;
        Pids ->
            Monitors = [begin Ref = erlang:monitor(process, Pid),
                              exit(Pid, kill),
                              Ref
                        end || Pid <- Pids],
            [receive {'DOWN', Ref, process, _, _} -> ok end || Ref <- Monitors],
            stop_processes()
    end.

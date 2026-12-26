%% Application management for a single-node native program.
%%
%% A native program has no .app files or code path. An application's
%% specification is registered with load({application, App, Keys}); an
%% application started without one runs the conventional App_app callback
%% module. Environment values live in a table owned by a small controller
%% process that starts on first use.
%%
%% The application a process belongs to is the one whose top supervisor is
%% the process or one of its '$ancestors'; during start/2 it is the starting
%% process itself.
-module(application).
-export([load/1, load/2, unload/1,
         start/1, start/2, stop/1,
         ensure_started/1, ensure_started/2,
         ensure_all_started/1, ensure_all_started/2, ensure_all_started/3,
         get_env/1, get_env/2, get_env/3, get_all_env/0, get_all_env/1,
         set_env/3, set_env/4, unset_env/2, unset_env/3,
         get_key/1, get_key/2, get_all_key/0, get_all_key/1,
         get_application/0, get_application/1,
         loaded_applications/0, which_applications/0, which_applications/1,
         info/0]).

-define(TABLE, nera_application_controller).

%%% Loading

load(Application) -> load(Application, []).

load({application, App, Keys}, _Distributed) when is_atom(App), is_list(Keys) ->
    ensure_table(),
    case ets:member(?TABLE, {spec, App}) of
        true -> {error, {already_loaded, App}};
        false ->
            ets:insert(?TABLE, {{spec, App}, Keys}),
            %% Values set before the application loaded win over its defaults.
            [ets:insert_new(?TABLE, {{env, App, K}, V}) || {K, V} <- proplists:get_value(env, Keys, [])],
            ok
    end;
load({application, _, _}, _) -> {error, badarg};
load(App, _) when is_atom(App) ->
    ensure_table(),
    case ets:member(?TABLE, {spec, App}) of
        true -> {error, {already_loaded, App}};
        false -> {error, {"no such file or directory", atom_to_list(App) ++ ".app"}}
    end;
load(_, _) -> {error, badarg}.

unload(App) when is_atom(App) ->
    ensure_table(),
    case ets:member(?TABLE, {running, App}) of
        true -> {error, {running, App}};
        false ->
            case ets:member(?TABLE, {spec, App}) of
                false -> {error, {not_loaded, App}};
                true ->
                    ets:delete(?TABLE, {spec, App}),
                    [ets:delete(?TABLE, K) || {K = {env, A, _}, _} <- ets:tab2list(?TABLE), A =:= App],
                    ok
            end
    end.

%%% Starting and stopping

start(App) -> start(App, temporary).

start(App, Type) when is_atom(App), Type =:= permanent; Type =:= transient;
                      Type =:= temporary; Type =:= normal ->
    ensure_table(),
    case is_builtin_app(App) of
        true -> ok;
        false ->
            case ets:member(?TABLE, {running, App}) of
                true -> {error, {already_started, App}};
                false -> start_app(App, Type)
            end
    end;
start(_, _) -> {error, badarg}.

start_app(App, _Type) ->
    Keys = spec(App),
    case missing_dependency(Keys) of
        {ok, Dep} -> {error, {not_started, Dep}};
        none ->
            {Mod, Args} = case proplists:get_value(mod, Keys) of
                {M, A} -> {M, A};
                undefined -> {app_module(App), []}
            end,
            case erlang:module_loaded(Mod) of
                true -> run_start(App, Mod, Args);
                false -> {error, {"no such file or directory", atom_to_list(App) ++ ".app"}}
            end
    end.

run_start(App, Mod, Args) ->
            Previous = erlang:put('$nera_application', App),
            Result = try Mod:start(normal, Args)
                     after restore_application(Previous) end,
            case Result of
                {ok, Pid} -> started(App, Mod, Pid, []);
                {ok, Pid, State} -> started(App, Mod, Pid, State);
                {error, Reason} -> {error, {Reason, {Mod, start, [normal, Args]}}};
                %% ignore, as when the top supervisor's init/1 returns it, or
                %% any other value: OTP reads it as a bad return.
                Other -> {error, {bad_return, {{Mod, start, [normal, Args]}, Other}}}
            end.

started(App, Mod, Pid, State) ->
    ets:insert(?TABLE, {{running, App}, {Mod, Pid, State}}),
    ets:insert(?TABLE, {{pid, Pid}, App}),
    ok.

restore_application(undefined) -> erlang:erase('$nera_application');
restore_application(Previous) -> erlang:put('$nera_application', Previous).

missing_dependency(Keys) ->
    Missing = [Dep || Dep <- proplists:get_value(applications, Keys, []),
                      not is_builtin_app(Dep), not ets:member(?TABLE, {running, Dep})],
    case Missing of
        [] -> none;
        [Dep | _] -> {ok, Dep}
    end.

stop(App) when is_atom(App) ->
    ensure_table(),
    case is_builtin_app(App) of
        true -> ok;
        false ->
            case ets:lookup(?TABLE, {running, App}) of
                [] -> {error, {not_started, App}};
                [{_, {Mod, Pid, State}}] ->
                    ets:delete(?TABLE, {running, App}),
                    ets:delete(?TABLE, {pid, Pid}),
                    Mod:stop(State),
                    ok
            end
    end.

ensure_started(App) -> ensure_started(App, temporary).

ensure_started(App, Type) ->
    case start(App, Type) of
        {error, {already_started, App}} -> ok;
        Other -> Other
    end.

ensure_all_started(Apps) -> ensure_all_started(Apps, temporary).

ensure_all_started(Apps, Type) -> ensure_all_started(Apps, Type, serial).

ensure_all_started(Apps, Type, _Mode) when is_list(Apps) ->
    started_all(Apps, Type, []);
ensure_all_started(App, Type, Mode) when is_atom(App) ->
    ensure_all_started([App], Type, Mode).

started_all([], _, Started) -> {ok, lists:reverse(Started)};
started_all([App | Rest], Type, Started) ->
    case ensure_all_one(App, Type, Started) of
        {ok, Started1} -> started_all(Rest, Type, Started1);
        {error, Reason} -> {error, {App, Reason}}
    end.

ensure_all_one(App, Type, Started) ->
    ensure_table(),
    case start(App, Type) of
        ok -> case is_builtin_app(App) of
                  true -> {ok, Started};
                  false -> {ok, [App | Started]}
              end;
        {error, {already_started, App}} -> {ok, Started};
        {error, {not_started, Dep}} ->
            case ensure_all_one(Dep, Type, Started) of
                {ok, Started1} -> ensure_all_one(App, Type, Started1);
                {error, _} = Error -> Error
            end;
        {error, _} = Error -> Error
    end.

%% Loaded, running or built in; kernel, stdlib and the like need no start.
spec(App) ->
    case ets:lookup(?TABLE, {spec, App}) of
        [{_, Keys}] -> Keys;
        [] -> []
    end.

%% Convention: AppName -> AppName_app.
app_module(App) -> list_to_atom(atom_to_list(App) ++ "_app").

is_builtin_app(sasl) -> true;
is_builtin_app(kernel) -> true;
is_builtin_app(stdlib) -> true;
is_builtin_app(crypto) -> true;
is_builtin_app(_) -> false.

%%% Environment

get_env(Key) ->
    case get_application() of
        {ok, App} -> get_env(App, Key);
        undefined -> undefined
    end.

get_env(App, Key) when is_atom(App) ->
    ensure_table(),
    case ets:lookup(?TABLE, {env, App, Key}) of
        [{_, Value}] -> {ok, Value};
        [] -> undefined
    end;
get_env(_, _) -> erlang:error(function_clause).

get_env(App, Key, Default) ->
    case get_env(App, Key) of
        {ok, Value} -> Value;
        undefined -> Default
    end.

get_all_env() ->
    case get_application() of
        {ok, App} -> get_all_env(App);
        undefined -> []
    end.

get_all_env(App) when is_atom(App) ->
    ensure_table(),
    nera_ms:run([{{{env, App, '$1'}, '$2'}, [], [{{'$1', '$2'}}]}], ets:tab2list(?TABLE));
get_all_env(_) -> erlang:error(function_clause).

set_env(App, Key, Value) -> set_env(App, Key, Value, []).

set_env(App, Key, Value, Options) when is_atom(App), is_list(Options) ->
    ensure_table(),
    ets:insert(?TABLE, {{env, App, Key}, Value}),
    ok;
set_env(_, _, _, _) -> erlang:error(function_clause).

unset_env(App, Key) -> unset_env(App, Key, []).

unset_env(App, Key, Options) when is_atom(App), is_list(Options) ->
    ensure_table(),
    ets:delete(?TABLE, {env, App, Key}),
    ok;
unset_env(_, _, _) -> erlang:error(function_clause).

%%% Specification keys

get_key(Key) ->
    case get_application() of
        {ok, App} -> get_key(App, Key);
        undefined -> undefined
    end.

get_key(App, Key) when is_atom(App), is_atom(Key) ->
    ensure_table(),
    case ets:lookup(?TABLE, {spec, App}) of
        [{_, Keys}] -> key(Key, Keys);
        [] -> undefined
    end;
get_key(_, _) -> erlang:error(function_clause).

key(Key, Keys) ->
    case lists:keyfind(Key, 1, Keys) of
        {Key, Value} -> {ok, Value};
        false -> default_key(Key)
    end.

%% The values OTP supplies for keys a specification leaves out.
default_key(description) -> {ok, ""};
default_key(vsn) -> {ok, ""};
default_key(modules) -> {ok, []};
default_key(registered) -> {ok, []};
default_key(applications) -> {ok, []};
default_key(included_applications) -> {ok, []};
default_key(env) -> {ok, []};
default_key(_) -> undefined.

get_all_key() ->
    case get_application() of
        {ok, App} -> get_all_key(App);
        undefined -> []
    end.

get_all_key(App) when is_atom(App) ->
    ensure_table(),
    case ets:lookup(?TABLE, {spec, App}) of
        [{_, Keys}] -> {ok, Keys};
        [] -> undefined
    end;
get_all_key(_) -> erlang:error(function_clause).

%%% Which application

get_application() -> get_application(self()).

get_application(Pid) when is_pid(Pid) ->
    ensure_table(),
    case Pid =:= self() andalso erlang:get('$nera_application') of
        App when is_atom(App), App =/= undefined, App =/= false -> {ok, App};
        _ -> application_of([Pid | ancestors(Pid)])
    end;
get_application(Module) when is_atom(Module) ->
    ensure_table(),
    Apps = sel([{{{spec, '$1'}, '$2'}, [], [{{'$1', '$2'}}]}]),
    case [App || {App, Keys} <- Apps, lists:member(Module, proplists:get_value(modules, Keys, []))] of
        [App | _] -> {ok, App};
        [] -> undefined
    end;
get_application(_) -> erlang:error(function_clause).

ancestors(Pid) when Pid =:= self() ->
    resolve(case erlang:get('$ancestors') of undefined -> []; L -> L end);
ancestors(Pid) ->
    case erlang:process_info(Pid, dictionary) of
        {dictionary, Dict} -> resolve(proplists:get_value('$ancestors', Dict, []));
        _ -> []
    end.

resolve(Names) ->
    lists:filtermap(fun(N) when is_pid(N) -> {true, N};
                       (N) when is_atom(N) ->
                            case erlang:whereis(N) of undefined -> false; P -> {true, P} end;
                       (_) -> false
                    end, Names).

application_of([]) -> undefined;
application_of([Pid | Rest]) ->
    case ets:lookup(?TABLE, {pid, Pid}) of
        [{_, App}] -> {ok, App};
        [] -> application_of(Rest)
    end.

%%% Introspection

loaded_applications() ->
    ensure_table(),
    [{App, describe(Keys, description), describe(Keys, vsn)}
     || {App, Keys} <- sel([{{{spec, '$1'}, '$2'}, [], [{{'$1', '$2'}}]}])].

which_applications() ->
    ensure_table(),
    Running = sel([{{{running, '$1'}, '_'}, [], ['$1']}]),
    [{App, describe(spec(App), description), describe(spec(App), vsn)} || App <- lists:sort(Running)].

which_applications(_Timeout) -> which_applications().

describe(Keys, Key) ->
    {ok, Value} = key(Key, Keys),
    Value.

info() ->
    [{loaded, loaded_applications()},
     {loading, []},
     {started, [{App, normal} || {App, _, _} <- which_applications()]},
     {start_p_false, []},
     {running, [{App, ets:lookup_element(?TABLE, {running, App}, 2)} || {App, _, _} <- which_applications()]},
     {starting, []}].

%%% The table and its owner

ensure_table() ->
    case ets:whereis(?TABLE) of
        undefined -> start_controller();
        _ -> ok
    end.

start_controller() ->
    Caller = self(),
    Ref = make_ref(),
    {Pid, Monitor} = spawn_monitor(fun() -> controller(Caller, Ref) end),
    receive
        {Ref, ready} -> erlang:demonitor(Monitor, [flush]), ok;
        %% Another process won the race; its table serves everyone.
        {'DOWN', Monitor, process, Pid, _} -> ok
    end.

controller(Caller, Ref) ->
    try
        ets:new(?TABLE, [named_table, public, set]),
        Caller ! {Ref, ready}
    catch error:badarg -> exit(already_started)
    end,
    controller_loop().

controller_loop() ->
    receive _ -> controller_loop() end.

%% The table holds nested keys, which the native select does not match.
sel(Spec) -> nera_ms:run(Spec, ets:tab2list(?TABLE)).

%% Modules are linked ahead of time; search paths cannot load BEAM files.
-module(code).
-export([which/1, ensure_loaded/1, is_loaded/1, all_loaded/0, priv_dir/1, lib_dir/1, lib_dir/2,
         get_path/0, where_is_file/1, del_path/1, is_sticky/1, purge/1, soft_purge/1,
         is_module_native/1, load_binary/3, load_file/1, delete/1, get_object_code/1,
         add_patha/1, add_pathsz/1, stick_mod/1, unstick_mod/1, objfile_extension/0]).
-export([init/1, handle_call/3]).

which(Module) when is_atom(Module) ->
    case erlang:module_loaded(Module) of
        true -> preloaded;
        false -> non_existing
    end;
which(_) -> erlang:error(badarg).

ensure_loaded(Module) when is_atom(Module) ->
    case erlang:module_loaded(Module) of
        true -> {module, Module};
        false -> {error, nofile}
    end;
ensure_loaded(_) -> erlang:error(badarg).

is_loaded(Module) when is_atom(Module) ->
    case erlang:module_loaded(Module) of
        true -> {file, preloaded};
        false -> false
    end;
is_loaded(_) -> erlang:error(badarg).

all_loaded() -> [{M, preloaded} || M <- nera_internal:loaded_modules()].

%% Applications live in lib/App[-Vsn] beside the executable, if anywhere.
lib_dir(App) when is_atom(App) ->
    case nera_internal:program_path() of
        Exe when is_binary(Exe) ->
            Lib = dir_of(binary_to_list(Exe)) ++ "/lib",
            Name = atom_to_list(App),
            case file:list_dir(Lib) of
                {ok, Entries} -> find_app(Lib, Name, lists:sort(Entries));
                {error, _} -> {error, bad_name}
            end;
        false -> {error, bad_name}
    end;
lib_dir(_) -> erlang:error(badarg).

lib_dir(App, SubDir) when is_atom(SubDir) ->
    case lib_dir(App) of
        {error, _} = Error -> Error;
        Dir -> Dir ++ "/" ++ atom_to_list(SubDir)
    end.

find_app(_, _, []) -> {error, bad_name};
find_app(Lib, Name, [Entry | Rest]) ->
    case Entry =:= Name orelse lists:prefix(Name ++ "-", Entry) of
        true -> Lib ++ "/" ++ Entry;
        false -> find_app(Lib, Name, Rest)
    end.

priv_dir(App) when is_atom(App) ->
    case lib_dir(App) of
        {error, _} = Error -> Error;
        Dir -> Dir ++ "/priv"
    end;
priv_dir(_) -> erlang:error(badarg).

get_path() -> server_call(get_path).

where_is_file(File) when is_list(File) ->
    find_file(File, get_path()).

find_file(_, []) -> non_existing;
find_file(File, [Dir | Rest]) ->
    Path = filename:join(Dir, File),
    case filelib:is_file(Path) of
        true -> Path;
        false -> find_file(File, Rest)
    end.

del_path(Path) when is_list(Path) -> server_call({del_path, Path});
del_path(_) -> false.

add_patha(Path) when is_list(Path) ->
    case filelib:is_dir(Path) of
        true -> server_call({add_patha, Path});
        false -> {error, bad_directory}
    end.

add_pathsz(Paths) when is_list(Paths) ->
    server_call({add_pathsz, Paths}).

load_file(Module) when is_atom(Module) ->
    case erlang:module_loaded(Module) of
        false -> {error, nofile};
        true ->
            case is_sticky(Module) of
                true -> {error, sticky_directory};
                false -> {module, Module}
            end
    end.

load_binary(Module, Filename, Binary)
  when is_atom(Module), is_list(Filename), is_binary(Binary) ->
    {error, badfile}.

delete(Module) when is_atom(Module) -> false.

get_object_code(Module) when is_atom(Module) -> error.

objfile_extension() -> ".beam".

stick_mod(Module) when is_atom(Module) -> server_call({sticky, Module, true}).

unstick_mod(Module) when is_atom(Module) -> server_call({sticky, Module, false}).

is_sticky(Module) when is_atom(Module) -> server_call({is_sticky, Module});
is_sticky(_) -> false.

server_call(Request) ->
    Pid = case whereis('$nera_code_server') of
        undefined ->
            case gen_server:start({local, '$nera_code_server'}, ?MODULE, [], []) of
                {ok, Started} -> Started;
                {error, {already_started, Existing}} -> Existing
            end;
        Existing -> Existing
    end,
    gen_server:call(Pid, Request, infinity).

init([]) -> {ok, {[], []}}.

handle_call(get_path, _, State = {Paths, _}) -> {reply, Paths, State};
handle_call({add_patha, Path}, _, {Paths, Sticky}) ->
    {reply, true, {[Path | lists:delete(Path, Paths)], Sticky}};
handle_call({add_pathsz, NewPaths}, _, {Paths, Sticky}) ->
    {reply, ok, {append_paths(NewPaths, Paths), Sticky}};
handle_call({del_path, Path}, _, {Paths, Sticky}) ->
    case lists:member(Path, Paths) of
        true -> {reply, true, {lists:delete(Path, Paths), Sticky}};
        false -> {reply, false, {Paths, Sticky}}
    end;
handle_call({is_sticky, Module}, _, State = {_, Sticky}) ->
    {reply, lists:member(Module, Sticky), State};
handle_call({sticky, Module, Value}, _, {Paths, Sticky}) ->
    Updated = case {Value, erlang:module_loaded(Module)} of
        {true, true} -> [Module | lists:delete(Module, Sticky)];
        {false, _} -> lists:delete(Module, Sticky);
        _ -> Sticky
    end,
    {reply, true, {Paths, Updated}}.

append_paths([], Paths) -> Paths;
append_paths([Path | Rest], Paths) when is_list(Path) ->
    Next = case filelib:is_dir(Path) andalso not lists:member(Path, Paths) of
        true -> Paths ++ [Path];
        false -> Paths
    end,
    append_paths(Rest, Next).

purge(_) -> false.

soft_purge(_) -> true.

is_module_native(_) -> false.

dir_of(Path) ->
    case lists:dropwhile(fun(C) -> C =/= $/ end, lists:reverse(Path)) of
        [] -> ".";
        [$/] -> "/";
        [$/ | Rev] -> lists:reverse(Rev)
    end.

%% The code server's queries for a program compiled ahead of time: every
%% module is linked in, so nothing is loaded, purged or searched for on disk.
-module(code).
-export([which/1, ensure_loaded/1, is_loaded/1, all_loaded/0, priv_dir/1, lib_dir/1, lib_dir/2,
         get_path/0, where_is_file/1, del_path/1, is_sticky/1, purge/1, soft_purge/1,
         is_module_native/1]).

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

get_path() -> [].

where_is_file(_) -> non_existing.

del_path(_) -> false.

is_sticky(_) -> false.

purge(_) -> false.

soft_purge(_) -> true.

is_module_native(_) -> false.

dir_of(Path) ->
    case lists:dropwhile(fun(C) -> C =/= $/ end, lists:reverse(Path)) of
        [] -> ".";
        [$/] -> "/";
        [$/ | Rev] -> lists:reverse(Rev)
    end.

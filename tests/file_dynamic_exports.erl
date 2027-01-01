%% SCRATCH_CWD
%% EXPECT: file_dynamic_exports_ok
%% NERA-905: the native file:read_file/1, write_file/2, list_dir/1 and
%% get_cwd/0 must work through erlang:apply/3 and external funs, and appear
%% in function_exported/3, as on BEAM. This module also runs under erlc and erl.
-module(file_dynamic_exports).
-export([test/0]).

test() ->
    ok = exercise("file_dynamic_apply", {
            fun (F, D) -> call(file, write_file, [F, D])
            end,
            fun (F) -> call(file, read_file, [F])
            end,
            fun (D) -> call(file, list_dir, [D])
            end,
            fun () -> call(file, get_cwd, [])
            end
        }),
    ok =
        exercise("file_dynamic_fun", {
            fun file:write_file/2,
            fun file:read_file/1,
            fun file:list_dir/1,
            fun file:get_cwd/0
        }),
    lists:foreach(fun ({Module, Function, Arity}) ->
            case erlang:function_exported(Module, Function, Arity) of
                true -> ok;
                false -> erlang:error({missing_export, Module, Function, Arity})
            end
        end, [{file, read_file, 1}, {file, write_file, 2}, {file, list_dir, 1}, {file, get_cwd, 0}]),
    false = erlang:function_exported(file, read_file, 3),
    false = erlang:function_exported(file, list_dir, 2),
    io:format("file_dynamic_exports_ok~n").

call(Module, Function, Args) -> erlang:apply(Module, Function, Args).

exercise(Dir, {Write, Read, List, GetCwd}) ->
    ok = file:make_dir(Dir),
    Notes = filename:join(Dir, "notes.txt"),
    Config = filename:join(Dir, "app.config"),
    ok = Write(Notes, <<"first line\n">>),
    ok = Write(Config, ["{port, ", "8080", "}.\n"]),
    {ok, <<"first line\n">>} = Read(Notes),
    {ok, <<"{port, 8080}.\n">>} = Read(list_to_binary(Config)),
    {error, enoent} = Read(filename:join(Dir, "missing.txt")),
    {ok, Names} = List(Dir),
    ["app.config", "notes.txt"] = lists:sort(Names),
    {error, enoent} = List(filename:join(Dir, "missing")),
    {ok, Cwd} = GetCwd(),
    {ok, Cwd} = file:get_cwd(),
    true = io_lib:printable_unicode_list(Cwd),
    ok = file:delete(Notes),
    ok = file:delete(Config),
    ok = file:del_dir(Dir).

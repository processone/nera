%% SCRATCH_CWD
%% EXPECT: file_dynamic_exports_ok
%% NERA-905: the native file:read_file/1, write_file/2, list_dir/1 and
%% get_cwd/0 must work through erlang:apply/3 and external funs, and appear
%% in function_exported/3, as on BEAM. spawn_link/3, spawn_monitor/3 and
%% spawn_opt/4 must start them too, as apply/3 does, and spawn/3 must start
%% write_file/2. A spawned process whose last call is the write must end with
%% it. This module also runs under erlc and erl.
-module(file_dynamic_exports).
-export([test/0, write_last/2]).

test() ->
    ok = exercise("file_dynamic_apply", applied(fun call/3)),
    ok = exercise("file_dynamic_nontail", applied(fun call_then_return/3)),
    ok =
        exercise("file_dynamic_fun", {
            fun file:write_file/2,
            fun file:read_file/1,
            fun file:list_dir/1,
            fun file:get_cwd/0
        }),
    ok = spawned("file_dynamic_spawn"),
    ok = ended_by_native("file_dynamic_last"),
    lists:foreach(fun ({Module, Function, Arity}) ->
            case erlang:function_exported(Module, Function, Arity) of
                true -> ok;
                false -> erlang:error({missing_export, Module, Function, Arity})
            end
        end, [{file, read_file, 1}, {file, write_file, 2}, {file, list_dir, 1}, {file, get_cwd, 0}]),
    false = erlang:function_exported(file, read_file, 3),
    false = erlang:function_exported(file, list_dir, 2),
    io:format("file_dynamic_exports_ok~n").

applied(Call) -> {fun (F, D) -> Call(file, write_file, [F, D])
        end, fun (F) -> Call(file, read_file, [F])
        end, fun (D) -> Call(file, list_dir, [D])
        end, fun () -> Call(file, get_cwd, [])
        end}.

call(Module, Function, Args) -> erlang:apply(Module, Function, Args).

%% The result is matched after apply/3 returns, so Nera compiles this as a
%% non-tail call: the caller must resume with the value of a native call that
%% waited on I/O.
call_then_return(Module, Function, Args) ->
    {result, Result} = {result, erlang:apply(Module, Function, Args)},
    Result.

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

%% Each child runs the native call and exits normally. A child that reran a
%% call woken from an I/O wait would never exit.
spawned(Dir) ->
    ok = file:make_dir(Dir),
    Old = process_flag(trap_exit, true),
    try
        Files =
            [{Kind, filename:join(Dir, atom_to_list(Kind) ++ ".txt")} ||
                Kind <- [spawn, spawn_link, spawn_monitor, spawn_opt]],
        lists:foreach(fun ({Kind, File}) ->
            Data = ["started by ", atom_to_list(Kind), "\n"],
            ok = exit_reason(Kind, file, write_file, [File, Data]),
            {ok, Written} = file:read_file(File),
            Written = iolist_to_binary(Data),
            ok = reads(Kind, Dir, File)
        end, Files),
        lists:foreach(fun ({_, File}) -> ok = file:delete(File)
        end, Files),
        ok = file:del_dir(Dir)
    after
        process_flag(trap_exit, Old)
    end.

%% A child started by plain spawn/3 can exit before a monitor is set, so only
%% the write, whose effect is checked, runs there.
reads(spawn, _, _) -> ok;
reads(Kind, Dir, File) ->
    ok = exit_reason(Kind, file, read_file, [File]),
    ok = exit_reason(Kind, file, read_file, [filename:join(Dir, "missing.txt")]),
    ok = exit_reason(Kind, file, list_dir, [Dir]),
    exit_reason(Kind, file, get_cwd, []).

%% noproc counts as a normal exit for plain spawn/3; the caller checks the
%% child's effect instead.
exit_reason(spawn, Module, Function, Args) ->
    Pid = spawn(Module, Function, Args),
    case down(Pid, monitor(process, Pid)) of
        normal -> ok;
        noproc -> ok;
        Reason -> {spawn, Reason}
    end;
exit_reason(spawn_link, Module, Function, Args) ->
    Pid = spawn_link(Module, Function, Args),
    receive
        {'EXIT', Pid, normal} -> ok;
        {'EXIT', Pid, Reason} -> {spawn_link, Reason}
    after
        5000 -> error({no_exit, spawn_link, Function})
    end;
exit_reason(spawn_monitor, Module, Function, Args) ->
    {Pid, Ref} = spawn_monitor(Module, Function, Args),
    normal_down(spawn_monitor, down(Pid, Ref));
exit_reason(spawn_opt, Module, Function, Args) ->
    {Pid, Ref} = spawn_opt(Module, Function, Args, [monitor]),
    normal_down(spawn_opt, down(Pid, Ref)).

%% A spawned function or fun whose last call is the native write ends with it,
%% as on BEAM, rather than starting over each time the write finishes. A
%% process woken from erlang:hibernate/3 reaches the write too.
ended_by_native(Dir) ->
    ok = file:make_dir(Dir),
    ByFunction = filename:join(Dir, "function.txt"),
    ByFun = filename:join(Dir, "fun.txt"),
    ByWake = filename:join(Dir, "wake.txt"),
    {Pid1, Ref1} = spawn_monitor(?MODULE, write_last, [ByFunction, <<"function\n">>]),
    normal = down(Pid1, Ref1),
    {Pid2, Ref2} = spawn_monitor(fun () -> file:write_file(ByFun, <<"fun\n">>)
            end),
    normal = down(Pid2, Ref2),
    {Pid3, Ref3} =
        spawn_monitor(fun () -> erlang:hibernate(file, write_file, [ByWake, <<"wake\n">>])
            end),
    Pid3 ! wake,
    normal = down(Pid3, Ref3),
    {ok, <<"function\n">>} = file:read_file(ByFunction),
    {ok, <<"fun\n">>} = file:read_file(ByFun),
    {ok, <<"wake\n">>} = file:read_file(ByWake),
    ok = file:delete(ByFunction),
    ok = file:delete(ByFun),
    ok = file:delete(ByWake),
    ok = file:del_dir(Dir).

write_last(File, Data) -> file:write_file(File, Data).

normal_down(_, normal) -> ok;
normal_down(Kind, Reason) -> {Kind, Reason}.

down(Pid, Ref) ->
    receive
        {'DOWN', Ref, process, Pid, Reason} -> Reason
    after
        5000 -> error({no_down, Pid})
    end.

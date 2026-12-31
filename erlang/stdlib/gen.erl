-module(gen).
-export([start/5, start/6, call/3, call/4, reply/2, format_status_header/2]).
-export([init_it/6, init_it/7]).

start(Behaviour, Link, Module, Args, Options) ->
    start_process(Behaviour, Link, unnamed, Module, Args, Options).

start(Behaviour, Link, Name, Module, Args, Options) ->
    case where_name(Name) of
        undefined -> start_process(Behaviour, Link, {named, Name}, Module, Args, Options);
        Pid -> {error, {already_started, Pid}}
    end.

start_process(Behaviour, Link, Name, Module, Args, Options) ->
    Starter = self(),
    Parent = case Link of
        link -> Starter;
        monitor -> Starter;
        _ -> self
    end,
    InitArgs = case Name of
        unnamed -> [Behaviour, Starter, Parent, Module, Args, Options];
        {named, ServerName} -> [Behaviour, Starter, Parent, ServerName, Module, Args, Options]
    end,
    Timeout = proplists:get_value(timeout, Options, infinity),
    SpawnOpts = proplists:get_value(spawn_opt, Options, []),
    case Link of
        link -> proc_lib:start_link(?MODULE, init_it, InitArgs, Timeout, SpawnOpts);
        monitor -> proc_lib:start_monitor(?MODULE, init_it, InitArgs, Timeout, SpawnOpts);
        _ -> proc_lib:start(?MODULE, init_it, InitArgs, Timeout, SpawnOpts)
    end.

init_it(Behaviour, Starter, Parent, Module, Args, Options) ->
    Behaviour:init_it(Starter, Parent, self(), Module, Args, Options).

init_it(Behaviour, Starter, Parent, Name, Module, Args, Options) ->
    case register_name(Name) of
        true -> Behaviour:init_it(Starter, Parent, Name, Module, Args, Options);
        {false, Pid} -> proc_lib:init_fail(Starter, {error, {already_started, Pid}}, {exit, normal, []})
    end.

where_name({local, Name}) -> whereis(Name);
where_name({global, Name}) -> apply(global, whereis_name, [Name]);
where_name({via, Module, Name}) -> apply(Module, whereis_name, [Name]);
where_name(_) -> erlang:error(badarg).

register_name({local, Name} = Registered) ->
    try register(Name, self()) of
        true -> true
    catch error:_ -> {false, where_name(Registered)}
    end;
register_name({global, Name} = Registered) ->
    registered_result(apply(global, register_name, [Name, self()]), Registered);
register_name({via, Module, Name} = Registered) ->
    registered_result(apply(Module, register_name, [Name, self()]), Registered).

registered_result(yes, _) -> true;
registered_result(no, Name) -> {false, where_name(Name)}.

call(Server, Label, Request) ->
    call(Server, Label, Request, 5000).

call(Server, Label, Request, Timeout)
  when Timeout =:= infinity; is_integer(Timeout), Timeout >= 0 ->
    Pid = resolve(Server),
    case Pid =:= self() of
        true -> exit(calling_self);
        false -> call_process(Pid, Label, Request, Timeout)
    end.

resolve(Pid) when is_pid(Pid) -> Pid;
resolve(Name) when is_atom(Name) -> resolve_registered(whereis(Name));
resolve({global, Name}) -> resolve_registered(apply(global, whereis_name, [Name]));
resolve({via, Module, Name}) -> resolve_registered(apply(Module, whereis_name, [Name]));
resolve({Name, Node}) when is_atom(Name), is_atom(Node) ->
    case Node =:= node() of
        true -> resolve(Name);
        false -> exit({nodedown, Node})
    end.

resolve_registered(Pid) when is_pid(Pid) -> Pid;
resolve_registered(undefined) -> exit(noproc).

call_process(Pid, Label, Request, infinity) ->
    Ref = erlang:monitor(process, Pid),
    Pid ! {Label, {self(), Ref}, Request},
    receive
        {Ref, Reply} -> erlang:demonitor(Ref, [flush]), {ok, Reply};
        {'DOWN', Ref, process, _, Reason} -> exit(Reason)
    end;
call_process(Pid, Label, Request, Timeout) ->
    Ref = erlang:monitor(process, Pid, [{alias, demonitor}]),
    Tag = [alias | Ref],
    Pid ! {Label, {self(), Tag}, Request},
    receive
        {Tag, Reply} -> erlang:demonitor(Ref, [flush]), {ok, Reply};
        {'DOWN', Ref, process, _, Reason} -> exit(Reason)
    after Timeout ->
        erlang:demonitor(Ref, [flush]),
        nera_internal:expose_call_replies(),
        receive
            {Tag, Reply} -> {ok, Reply}
        after 0 ->
            exit(timeout)
        end
    end.

reply({_Pid, [alias | Ref] = Tag}, Reply) when is_reference(Ref) ->
    try Ref ! {Tag, Reply} catch error:badarg -> ok end,
    ok;
reply({_Pid, [[alias | Ref] | _] = Tag}, Reply) when is_reference(Ref) ->
    try Ref ! {Tag, Reply} catch error:badarg -> ok end,
    ok;
reply({Pid, Tag}, Reply) ->
    try Pid ! {Tag, Reply} catch error:badarg -> ok end,
    ok.

format_status_header(Prefix, Name) when is_atom(Name) ->
    lists:concat([Prefix, " ", Name]);
format_status_header(Prefix, Name) when is_pid(Name) ->
    lists:concat([Prefix, " ", nera_internal:pid_to_list(Name)]);
format_status_header(Prefix, Name) ->
    {Prefix, Name}.

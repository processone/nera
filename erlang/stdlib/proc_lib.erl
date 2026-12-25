%% Minimal proc_lib implementation for nera.
%%
%% proc_lib wraps spawn/spawn_link to set up process metadata
%% ($ancestors, $initial_call in process dictionary) and integrates
%% with error_logger for crash reports.
%%
%% Supports: spawn_link/1..4, spawn/1..4, spawn_opt/2..5,
%%           init_ack/1,2, init_fail/2,3, start/3,4,5, start_link/3,4,5,
%%           start_monitor/3,4,5, hibernate/3, set_label/1, get_label/1,
%%           stop/1,3, initial_call/1, translate_initial_call/1
%%
%% Not supported: spawning on another node, crash report formatting.

-module(proc_lib).
-export([spawn_link/1, spawn_link/2, spawn_link/3, spawn_link/4,
         spawn/1, spawn/2, spawn/3, spawn/4,
         spawn_opt/2, spawn_opt/3, spawn_opt/4, spawn_opt/5,
         init_ack/1, init_ack/2,
         init_fail/2, init_fail/3,
         start_link/3, start_link/4, start_link/5,
         start/3, start/4, start/5,
         start_monitor/3, start_monitor/4, start_monitor/5,
         hibernate/3, set_label/1, get_label/1,
         stop/1, stop/3,
         initial_call/1, translate_initial_call/1]).

-export([wake_up/3]).

%% The process runs Fun with proc_lib's metadata. Ancestors are the parent
%% (its registered name when it has one) followed by the parent's own
%% ancestors, as in OTP.
spawn_link(Fun) when is_function(Fun) ->
    erlang:spawn_opt(entry(Fun), [link]).

spawn_link(Mod, Fun, Args) ->
    erlang:spawn_opt(entry(Mod, Fun, Args), [link]).

spawn(Fun) when is_function(Fun) ->
    erlang:spawn(entry(Fun)).

%% Only the local node exists, so spawning on a node means spawning here.
spawn(Node, Fun) when Node =:= node(), is_function(Fun) ->
    erlang:spawn(entry(Fun)).

spawn(Mod, Fun, Args) ->
    erlang:spawn(entry(Mod, Fun, Args)).

spawn_opt(Fun, Opts) when is_function(Fun), is_list(Opts) ->
    erlang:spawn_opt(entry(Fun), Opts).

spawn_opt(Mod, Fun, Args, Opts) when is_list(Opts) ->
    erlang:spawn_opt(entry(Mod, Fun, Args), Opts).

%% Only the local node exists, so a node argument must be this node.
spawn_link(Node, Fun) when Node =:= node(), is_function(Fun) ->
    spawn_link(Fun).

spawn_link(Node, Mod, Fun, Args) when Node =:= node() ->
    spawn_link(Mod, Fun, Args).

spawn(Node, Mod, Fun, Args) when Node =:= node() ->
    ?MODULE:spawn(Mod, Fun, Args).

spawn_opt(Node, Fun, Opts) when Node =:= node(), is_function(Fun), is_list(Opts) ->
    spawn_opt(Fun, Opts).

spawn_opt(Node, Mod, Fun, Args, Opts) when Node =:= node(), is_list(Opts) ->
    spawn_opt(Mod, Fun, Args, Opts).

entry(Fun) ->
    Ancestors = ancestors_for_child(),
    fun() ->
        put('$ancestors', Ancestors),
        put('$initial_call', {erlang, apply, [Fun, []]}),
        run_fun(Fun)
    end.

entry(Mod, Fun, Args) ->
    Ancestors = ancestors_for_child(),
    fun() ->
        put('$ancestors', Ancestors),
        put('$initial_call', {Mod, Fun, length(Args)}),
        run_mfa(Mod, Fun, Args)
    end.

ancestors_for_child() ->
    Me = case process_info(self(), registered_name) of
        {registered_name, Name} when Name =/= [] -> Name;
        _ -> self()
    end,
    case get('$ancestors') of
        Ancestors when is_list(Ancestors) -> [Me | Ancestors];
        _ -> [Me]
    end.

run_fun(Fun) ->
    try Fun()
    catch
        Class:Reason ->
            report_crash(Class, Reason, "Error in process ~p: ~p:~p~n",
                         [self(), Class, Reason]),
            erlang:exit(Reason)
    end.

run_mfa(Mod, Fun, Args) ->
    try apply(Mod, Fun, Args)
    catch
        Class:Reason ->
            report_crash(Class, Reason, "Error in process ~p (~p:~p/~p): ~p:~p~n",
                         [self(), Mod, Fun, length(Args), Class, Reason]),
            erlang:exit(Reason)
    end.

%% As in OTP, leaving with exit(normal) or a shutdown reason is not a crash.
report_crash(exit, normal, _Format, _Args) -> ok;
report_crash(exit, shutdown, _Format, _Args) -> ok;
report_crash(exit, {shutdown, _}, _Format, _Args) -> ok;
report_crash(_Class, _Reason, Format, Args) -> error_logger:error_msg(Format, Args).

%% Hibernate and resume in M:F(A) with proc_lib's crash handling, as OTP does.
hibernate(Mod, Fun, Args) when is_atom(Mod), is_atom(Fun), is_list(Args) ->
    erlang:hibernate(?MODULE, wake_up, [Mod, Fun, Args]).

wake_up(Mod, Fun, Args) ->
    run_mfa(Mod, Fun, Args).

%% The label shows in observer-style tools; here it is only kept in the
%% process dictionary under OTP's key.
set_label(Label) ->
    put('$process_label', Label),
    ok.

get_label(Pid) when Pid =:= self() ->
    case get('$process_label') of
        undefined -> undefined;
        Label -> Label
    end;
get_label(Pid) when is_pid(Pid) ->
    case process_info(Pid, dictionary) of
        {dictionary, Dict} ->
            case lists:keyfind('$process_label', 1, Dict) of
                {_, Label} -> Label;
                false -> undefined
            end;
        undefined -> undefined
    end.

initial_call(Pid) when is_pid(Pid) ->
    case process_info(Pid, dictionary) of
        {dictionary, Dict} ->
            case lists:keyfind('$initial_call', 1, Dict) of
                {_, {Mod, Fun, Args}} when is_list(Args) -> {Mod, Fun, Args};
                {_, {Mod, Fun, Arity}} -> {Mod, Fun, [list_to_atom("Argument__" ++ integer_to_list(I)) || I <- lists:seq(1, Arity)]};
                false -> false
            end;
        undefined -> false
    end.

translate_initial_call(Pid) when is_pid(Pid) ->
    case process_info(Pid, dictionary) of
        {dictionary, Dict} ->
            case lists:keyfind('$initial_call', 1, Dict) of
                {_, {erlang, apply, [Fun, []]}} when is_function(Fun) ->
                    {erlang, apply, 2};
                {_, {Mod, Fun, Arity}} when is_integer(Arity) -> {Mod, Fun, Arity};
                {_, {Mod, Fun, Args}} when is_list(Args) -> {Mod, Fun, length(Args)};
                false -> {proc_lib, init_p, 5}
            end;
        undefined -> {proc_lib, init_p, 5}
    end.

%% init_ack/1 — shorthand for init_ack(Parent, Return).
%% Sends the ack to the parent (caller of start_link).
init_ack(Return) ->
    case get('$ancestors') of
        [Parent | _] -> init_ack(Parent, Return);
        _ -> ok
    end,
    ok.

%% init_ack/2
init_ack(Parent, Return) ->
    Parent ! {init_ack, self(), Return},
    ok.

%% init_fail answers the starter, then ends the process with the exception.
%% The link to the starter is dropped first, so the starter gets Return and
%% is not also taken down by the exit signal.
init_fail(Return, {Class, Reason, Stacktrace}) ->
    case get('$ancestors') of
        [Parent | _] -> init_fail(Parent, Return, {Class, Reason, Stacktrace});
        _ -> erlang:raise(Class, Reason, Stacktrace)
    end.

init_fail(Parent, Return, {Class, Reason, Stacktrace}) ->
    case is_pid(Parent) of
        true -> erlang:unlink(Parent);
        false -> ok
    end,
    init_ack(Parent, Return),
    erlang:raise(Class, Reason, Stacktrace).

start_link(Mod, Fun, Args) ->
    start_link(Mod, Fun, Args, infinity, []).

start_link(Mod, Fun, Args, Timeout) ->
    start_link(Mod, Fun, Args, Timeout, []).

start_link(Mod, Fun, Args, Timeout, Opts) ->
    sync_start(link, Mod, Fun, Args, Timeout, Opts).

start(Mod, Fun, Args) ->
    start(Mod, Fun, Args, infinity, []).

start(Mod, Fun, Args, Timeout) ->
    start(Mod, Fun, Args, Timeout, []).

start(Mod, Fun, Args, Timeout, Opts) ->
    sync_start(nolink, Mod, Fun, Args, Timeout, Opts).

start_monitor(Mod, Fun, Args) ->
    start_monitor(Mod, Fun, Args, infinity, []).

start_monitor(Mod, Fun, Args, Timeout) ->
    start_monitor(Mod, Fun, Args, Timeout, []).

start_monitor(Mod, Fun, Args, Timeout, Opts) ->
    sync_start(monitor, Mod, Fun, Args, Timeout, Opts).

%% Spawn Mod:Fun(Args) and wait for init_ack or the child's exit. How the
%% caller relates to the child is Kind: link, nolink or monitor (the caller
%% gets {ok, {Pid, MRef}} then). The child is always monitored from creation,
%% because it can die before the caller runs again.
sync_start(Kind, Mod, Fun, Args, Timeout, Opts) ->
    Parent = self(),
    Ancestors = ancestors_for_child(),
    SpawnOpts = case Kind of
        link -> [link, monitor | Opts];
        _ -> [monitor | Opts]
    end,
    {Pid, MRef} = erlang:spawn_opt(fun() ->
        start_init(Parent, Ancestors, Mod, Fun, Args)
    end, SpawnOpts),
    receive
        {init_ack, Pid, Return} ->
            case Kind of
                monitor ->
                    case Return of
                        {ok, _} -> {ok, {Pid, MRef}};
                        _ -> erlang:demonitor(MRef, [flush]), Return
                    end;
                _ ->
                    erlang:demonitor(MRef, [flush]),
                    Return
            end;
        {'DOWN', MRef, process, Pid, Reason} ->
            %% The link's EXIT precedes DOWN. Consume only this child's exit,
            %% as OTP does, leaving unrelated messages untouched.
            case Kind of
                link ->
                    erlang:unlink(Pid),
                    receive {'EXIT', Pid, _} -> ok after 0 -> ok end;
                _ -> ok
            end,
            {error, Reason}
    after Timeout ->
        %% Unlink before killing so a non-trapping caller survives the timeout.
        %% Await DOWN even for a trapping child: return only after it is dead.
        erlang:unlink(Pid),
        erlang:exit(Pid, kill),
        receive {'DOWN', MRef, process, Pid, _} -> ok end,
        receive {'EXIT', Pid, _} -> ok after 0 -> ok end,
        {error, timeout}
    end.

start_init(_Parent, Ancestors, Mod, Fun, Args) ->
    put('$ancestors', Ancestors),
    put('$initial_call', {Mod, Fun, length(Args)}),
    try apply(Mod, Fun, Args)
    catch
        Class:Reason:Stacktrace ->
            report_crash(Class, Reason, "Error in process ~p (~p:~p/~p): ~p:~p~n",
                         [self(), Mod, Fun, length(Args), Class, Reason]),
            %% Preserve OTP's exit envelope, not just the caught reason.
            case Class of
                error -> erlang:exit({Reason, Stacktrace});
                throw -> erlang:exit({{nocatch, Reason}, Stacktrace});
                exit -> erlang:exit(Reason)
            end
    end.

%% stop/1,3 ask the process to terminate through the system protocol and wait
%% for it to exit with that reason, as OTP does.
stop(Process) ->
    stop(Process, normal, infinity).

stop(Process, Reason, Timeout) ->
    Mref = erlang:monitor(process, Process),
    T0 = erlang:monotonic_time(millisecond),
    Remaining = fun() ->
        case Timeout of
            infinity -> infinity;
            _ -> max(0, Timeout - (erlang:monotonic_time(millisecond) - T0))
        end
    end,
    try sys:terminate(Process, Reason, Timeout) of
        ok ->
            receive
                {'DOWN', Mref, _, _, Reason} -> ok;
                {'DOWN', Mref, _, _, Reason2} -> exit(Reason2)
            after Remaining() ->
                erlang:demonitor(Mref, [flush]),
                exit(timeout)
            end
    catch
        exit:{noproc, {sys, terminate, _}} ->
            erlang:demonitor(Mref, [flush]),
            exit(noproc);
        exit:{ExitReason, {sys, terminate, _}} ->
            erlang:demonitor(Mref, [flush]),
            exit(ExitReason)
    end.

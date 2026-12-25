%% Minimal sys implementation for nera.
%%
%% The system message protocol of OTP special processes: a process receives
%% {system, From, Request}, hands it to handle_system_msg/6, and the callback
%% module resumes the process through system_continue/3, ends it through
%% system_terminate/4, and exposes its state through system_get_state/1 and
%% system_replace_state/2.
%%
%% Supports: get_state, replace_state, get_status, suspend, resume, terminate,
%% handle_system_msg/6,7, debug_options/1, handle_debug/4, install/2,
%% remove/2, get_log/1, print_log/1.
%%
%% Debug is always an opaque list: tracing and event logs are not recorded,
%% so get_log/1 returns an empty log and install/2 accepts any function.

-module(sys).
-export([suspend/1, suspend/2, resume/1, resume/2,
         get_state/1, get_state/2,
         replace_state/2, replace_state/3,
         get_status/1, get_status/2,
         terminate/2, terminate/3,
         log/2, log/3, trace/2, trace/3, statistics/2, statistics/3,
         no_debug/1, no_debug/2,
         log_to_file/2, log_to_file/3,
         install/2, install/3, remove/2, remove/3,
         get_log/1, print_log/1,
         debug_options/1, handle_debug/4,
         handle_system_msg/6, handle_system_msg/7,
         change_code/4, change_code/5]).

-define(DEFAULT_TIMEOUT, 5000).

suspend(Name) -> send_system_msg(Name, suspend, suspend, [Name], ?DEFAULT_TIMEOUT).
suspend(Name, Timeout) -> send_system_msg(Name, suspend, suspend, [Name, Timeout], Timeout).
resume(Name) -> send_system_msg(Name, resume, resume, [Name], ?DEFAULT_TIMEOUT).
resume(Name, Timeout) -> send_system_msg(Name, resume, resume, [Name, Timeout], Timeout).

get_state(Name) -> get_state(Name, ?DEFAULT_TIMEOUT).
get_state(Name, Timeout) ->
    case send_system_msg(Name, get_state, get_state, [Name, Timeout], Timeout) of
        {ok, State} -> State;
        {error, Reason} -> error(Reason)
    end.

replace_state(Name, StateFun) -> replace_state(Name, StateFun, ?DEFAULT_TIMEOUT).
replace_state(Name, StateFun, Timeout) ->
    case send_system_msg(Name, replace_state, {replace_state, StateFun},
                         [Name, StateFun, Timeout], Timeout) of
        {ok, State} -> State;
        {error, Reason} -> error(Reason)
    end.

get_status(Name) -> get_status(Name, ?DEFAULT_TIMEOUT).
get_status(Name, Timeout) ->
    send_system_msg(Name, get_status, get_status, [Name, Timeout], Timeout).

terminate(Name, Reason) -> terminate(Name, Reason, ?DEFAULT_TIMEOUT).
terminate(Name, Reason, Timeout) ->
    send_system_msg(Name, terminate, {terminate, Reason}, [Name, Reason, Timeout], Timeout).

%% Debug facilities need no process state here; they answer as OTP does.
log(Name, Flag) -> log(Name, Flag, ?DEFAULT_TIMEOUT).
log(Name, Flag, Timeout) ->
    send_system_msg(Name, log, {debug, {log, Flag}}, [Name, Flag, Timeout], Timeout).
trace(Name, Flag) -> trace(Name, Flag, ?DEFAULT_TIMEOUT).
trace(Name, Flag, Timeout) ->
    send_system_msg(Name, trace, {debug, {trace, Flag}}, [Name, Flag, Timeout], Timeout).
statistics(Name, Flag) -> statistics(Name, Flag, ?DEFAULT_TIMEOUT).
statistics(Name, Flag, Timeout) ->
    send_system_msg(Name, statistics, {debug, {statistics, Flag}}, [Name, Flag, Timeout], Timeout).
no_debug(Name) -> no_debug(Name, ?DEFAULT_TIMEOUT).
no_debug(Name, Timeout) ->
    send_system_msg(Name, no_debug, {debug, no_debug}, [Name, Timeout], Timeout).
log_to_file(Name, FileName) -> log_to_file(Name, FileName, ?DEFAULT_TIMEOUT).
log_to_file(Name, FileName, Timeout) ->
    send_system_msg(Name, log_to_file, {debug, {log_to_file, FileName}},
                    [Name, FileName, Timeout], Timeout).
install(Name, FuncSpec) -> install(Name, FuncSpec, ?DEFAULT_TIMEOUT).
install(Name, {_Func, _FuncState} = FuncSpec, Timeout) ->
    send_system_msg(Name, install, {debug, {install, FuncSpec}},
                    [Name, FuncSpec, Timeout], Timeout).
remove(Name, Func) -> remove(Name, Func, ?DEFAULT_TIMEOUT).
remove(Name, Func, Timeout) ->
    send_system_msg(Name, remove, {debug, {remove, Func}}, [Name, Func, Timeout], Timeout).

get_log(_Debug) -> [].
print_log(_Debug) -> ok.

change_code(Name, Module, OldVsn, Extra) ->
    change_code(Name, Module, OldVsn, Extra, ?DEFAULT_TIMEOUT).
change_code(Name, Module, OldVsn, Extra, Timeout) ->
    send_system_msg(Name, change_code, {change_code, Module, OldVsn, Extra},
                    [Name, Module, OldVsn, Extra, Timeout], Timeout).

%% Debug options are not recorded; the list is kept so callers can thread it.
debug_options(Options) when is_list(Options) -> [];
debug_options(Options) -> error(badarg, [Options]).

handle_debug(Debug, _FormFunc, _Extra, _Event) -> Debug.

%% The calling side. As in OTP, the call exits with {noproc, {sys, Fun, Args}}
%% when the process is gone, and with {timeout, ...} when it does not answer.
send_system_msg(Name, Fun, Request, Args, Timeout) ->
    Pid = case Name of
              _ when is_pid(Name) -> Name;
              _ when is_atom(Name) -> whereis(Name);
              {local, N} -> whereis(N);
              _ -> exit({noproc, {?MODULE, Fun, Args}})
          end,
    case Pid of
        undefined -> exit({noproc, {?MODULE, Fun, Args}});
        _ -> ok
    end,
    MRef = erlang:monitor(process, Pid),
    Tag = make_ref(),
    Pid ! {system, {self(), Tag}, Request},
    receive
        {Tag, Reply} ->
            erlang:demonitor(MRef, [flush]),
            Reply;
        {'DOWN', MRef, process, _, Reason} ->
            exit({Reason, {?MODULE, Fun, Args}})
    after Timeout ->
        erlang:demonitor(MRef, [flush]),
        exit({timeout, {?MODULE, Fun, Args}})
    end.

%% The process side. handle_system_msg/6 does not return: the callback module
%% continues, terminates or stays suspended, as in OTP.
handle_system_msg(Msg, From, Parent, Mod, Debug, Misc) ->
    handle_system_msg(Msg, From, Parent, Mod, Debug, Misc, false).

handle_system_msg(Msg, From, Parent, Mod, Debug, Misc, _Hibernate) ->
    do_system_msg(running, Msg, From, Parent, Mod, Debug, Misc).

do_system_msg(SysState, Msg, From, Parent, Mod, Debug, Misc) ->
    case do_cmd(SysState, Msg, Parent, Mod, Debug, Misc) of
        {suspended, Reply, NDebug, NMisc} ->
            gen_server:reply(From, Reply),
            suspend_loop(suspended, Parent, Mod, NDebug, NMisc);
        {running, Reply, NDebug, NMisc} ->
            gen_server:reply(From, Reply),
            Mod:system_continue(Parent, NDebug, NMisc);
        {{terminating, Reason}, Reply, NDebug, NMisc} ->
            gen_server:reply(From, Reply),
            Mod:system_terminate(Reason, Parent, NDebug, NMisc)
    end.

%% While suspended only system messages and the parent's exit are served, so
%% the process's own messages stay queued, as in OTP.
suspend_loop(SysState, Parent, Mod, Debug, Misc) ->
    receive
        {system, From, Msg} ->
            do_system_msg(SysState, Msg, From, Parent, Mod, Debug, Misc);
        {'EXIT', Parent, Reason} ->
            Mod:system_terminate(Reason, Parent, Debug, Misc)
    end.

do_cmd(_, suspend, _Parent, _Mod, Debug, Misc) ->
    {suspended, ok, Debug, Misc};
do_cmd(_, resume, _Parent, _Mod, Debug, Misc) ->
    {running, ok, Debug, Misc};
do_cmd(SysState, get_state, _Parent, Mod, Debug, Misc) ->
    {SysState, callback_state(Mod, Misc), Debug, Misc};
do_cmd(SysState, {replace_state, StateFun}, _Parent, Mod, Debug, Misc) ->
    {Res, NMisc} = replace_state_misc(Mod, StateFun, Misc),
    {SysState, Res, Debug, NMisc};
do_cmd(SysState, get_status, Parent, Mod, Debug, Misc) ->
    PDict = get(),
    Specific = case is_exported(Mod, format_status, 2) of
                   true -> Mod:format_status(normal, [PDict, SysState, Parent, Debug, Misc]);
                   false -> [{data, [{"Misc", Misc}]}]
               end,
    Status = {status, self(), {module, Mod}, [PDict, SysState, Parent, Debug, Specific]},
    {SysState, Status, Debug, Misc};
do_cmd(_SysState, {terminate, Reason}, _Parent, _Mod, Debug, Misc) ->
    {{terminating, Reason}, ok, Debug, Misc};
do_cmd(SysState, {change_code, Module, OldVsn, Extra}, _Parent, Mod, Debug, Misc) ->
    case is_exported(Mod, system_code_change, 4) of
        true ->
            case catch Mod:system_code_change(Misc, Module, OldVsn, Extra) of
                {ok, NMisc} -> {SysState, ok, Debug, NMisc};
                Else -> {SysState, {error, Else}, Debug, Misc}
            end;
        false ->
            {SysState, {error, {not_supported, Mod}}, Debug, Misc}
    end;
do_cmd(SysState, {debug, _}, _Parent, _Mod, Debug, Misc) ->
    {SysState, ok, Debug, Misc};
do_cmd(SysState, _Other, _Parent, _Mod, Debug, Misc) ->
    {SysState, {error, unknown_system_msg}, Debug, Misc}.

callback_state(Mod, Misc) ->
    case is_exported(Mod, system_get_state, 1) of
        true ->
            Mod:system_get_state(Misc);
        false ->
            {ok, Misc}
    end.

is_exported(Mod, Function, Arity) ->
    lists:member({Function, Arity}, Mod:module_info(exports)).

replace_state_misc(Mod, StateFun, Misc) ->
    case is_exported(Mod, system_replace_state, 2) of
        true ->
            try Mod:system_replace_state(StateFun, Misc) of
                {ok, NState, NMisc} -> {{ok, NState}, NMisc}
            catch
                _:_ -> {{error, {callback_failed, {Mod, system_replace_state}}}, Misc}
            end;
        false ->
            try StateFun(Misc) of
                NMisc -> {{ok, NMisc}, NMisc}
            catch
                _:_ -> {{error, {callback_failed, {Mod, system_replace_state}}}, Misc}
            end
    end.

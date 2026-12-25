%% EXPECT: sys_special_process_ok
%% OTP parity for a hand-written special process, as Cowboy's and Ranch's are
%% (NERA-716 part 6): proc_lib:start_link with init_ack, the sys protocol
%% through sys:handle_system_msg/6, proc_lib:hibernate/3, proc_lib:set_label/1,
%% the proc_lib spawn variants and init_fail. The trace is the same on BEAM.
-module(sys_special_process).
-export([test/0]).
-export([init/2, loop/2, system_continue/3, system_terminate/4, system_code_change/4,
         start_fail/1, hib_entry/2]).

test() ->
    process_flag(trap_exit, false),
    {ok, P} = proc_lib:start_link(?MODULE, init, [self(), #{count => 0}]),
    t(started, is_pid(P)),
    t(label, begin P ! {get_label, self()}, receive {label, L} -> L after 1000 -> none end end),
    t(label_of, proc_lib:get_label(P)),
    P ! bump, P ! bump,
    t(get_state, plain(sys:get_state(P))),
    t(replace_state, plain(sys:replace_state(P, fun(S) -> S#{count := 40} end))),
    P ! bump,
    t(after_replace, plain(sys:get_state(P))),
    {status, P, {module, Mod}, [_PDict, running, Parent, _Debug, _Misc]} = sys:get_status(P),
    t(status, {Mod, Parent =:= self()}),
    t(suspend, sys:suspend(P)),
    P ! bump,
    t(suspended_state, plain(sys:get_state(P))),
    t(resume, sys:resume(P)),
    t(resumed_state, plain(sys:get_state(P))),
    t(initial_call, proc_lib:initial_call(P)),
    t(translate, proc_lib:translate_initial_call(P)),

    %% hibernate through proc_lib wakes at the given function
    P ! hibernate,
    timer:sleep(30),
    P ! bump,
    t(after_hibernate, plain(sys:get_state(P))),

    %% terminate through the sys protocol, then proc_lib:stop
    M = monitor(process, P),
    t(stop, proc_lib:stop(P, normal, 1000)),
    receive {'DOWN', M, process, P, R} -> t(down, R) after 1000 -> t(down, none) end,

    %% a process whose parent exits terminates with the parent's reason
    Self = self(),
    {Mid, MidRef} = spawn_monitor(fun() ->
        {ok, C} = proc_lib:start_link(?MODULE, init, [self(), #{count => 0}]),
        Self ! {child, C},
        receive stop -> exit(parent_gone) end
    end),
    ChildPid = receive {child, C0} -> C0 after 1000 -> none end,
    CRef = monitor(process, ChildPid),
    Mid ! stop,
    receive {'DOWN', MidRef, process, Mid, _} -> ok end,
    receive {'DOWN', CRef, process, ChildPid, CR} -> t(parent_exit, CR) after 1000 -> t(parent_exit, none) end,

    %% spawn variants
    {SP, SRef} = proc_lib:spawn_opt(fun() -> exit(spawned) end, [monitor]),
    receive {'DOWN', SRef, process, SP, SR} -> t(spawn_monitor, SR) after 1000 -> t(spawn_monitor, none) end,
    {OP, ORef} = proc_lib:spawn_opt(fun() -> exit(opted) end, [monitor]),
    receive {'DOWN', ORef, process, OP, OR} -> t(spawn_opt, OR) after 1000 -> t(spawn_opt, none) end,
    Anc = proc_lib:spawn(fun() -> Self ! {ancestors, get('$ancestors')} end),
    receive {ancestors, A} -> t(ancestors, A =:= [Self]), t(is_spawn_pid, is_pid(Anc)) after 1000 -> t(ancestors, none) end,

    %% start/3 without a link, and init_fail
    {ok, Q} = proc_lib:start(?MODULE, init, [self(), #{count => 0}]),
    t(start_nolink, is_pid(Q)),
    exit(Q, kill),
    t(start_fail, proc_lib:start(?MODULE, start_fail, [return_error])),
    t(start_timeout, proc_lib:start(timer, sleep, [infinity], 50)),
    io:format("sys_special_process_ok~n").

t(Tag, Value) -> io:format("~w: ~w~n", [Tag, Value]).

plain(Map) -> lists:sort(maps:to_list(Map)).

%% The special process, in the shape of Cowboy's and Ranch's.
init(Parent, State) ->
    proc_lib:set_label({special, test}),
    proc_lib:init_ack(Parent, {ok, self()}),
    loop(Parent, State).

loop(Parent, #{count := N} = State) ->
    receive
        {system, From, Request} ->
            sys:handle_system_msg(Request, From, Parent, ?MODULE, [], State);
        {'EXIT', Parent, Reason} ->
            exit(Reason);
        {get_label, Pid} ->
            Pid ! {label, element(2, process_info(self(), dictionary)) =/= []},
            loop(Parent, State);
        bump ->
            loop(Parent, State#{count := N + 1});
        hibernate ->
            proc_lib:hibernate(?MODULE, hib_entry, [Parent, State]);
        _ ->
            loop(Parent, State)
    end.

hib_entry(Parent, State) ->
    loop(Parent, State#{woke => true}).

system_continue(Parent, _Debug, State) ->
    loop(Parent, State).

system_terminate(Reason, _Parent, _Debug, _Misc) ->
    exit(Reason).

system_code_change(Misc, _Module, _OldVsn, _Extra) ->
    {ok, Misc}.

start_fail(return_error) ->
    proc_lib:init_fail({error, nope}, {exit, normal, []}).

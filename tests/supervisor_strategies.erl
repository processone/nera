%% EXPECT: supervisor_strategies_ok
%% OTP parity for supervisor (NERA-716 part 6): one_for_all, rest_for_one,
%% map child specs and flags, start_child, terminate_child, restart_child,
%% delete_child, which_children and count_children on static children.
%% The trace lines are the same on BEAM.
-module(supervisor_strategies).
-export([test/0]).
-export([init/1, start_worker/2, worker_loop/2]).

test() ->
    process_flag(trap_exit, false),
    register(sup_test_main, self()),

    %% one_for_all: a crash restarts every child, the others stopped last first
    {ok, S1} = supervisor:start_link(?MODULE, {one_for_all, [a, b, c]}),
    t(ofa_start, events()),
    crash(S1, b),
    t(ofa_restart, events()),
    stop_sup(S1),
    t(ofa_stop, events()),

    %% rest_for_one: the crashed child and the ones started after it restart
    {ok, S2} = supervisor:start_link(?MODULE, {rest_for_one, [a, b, c]}),
    events(),
    crash(S2, b),
    t(rfo_restart, events()),
    crash(S2, c),
    t(rfo_restart_last, events()),
    crash(S2, a),
    t(rfo_restart_first, events()),
    stop_sup(S2),
    events(),

    %% one_for_one
    {ok, S3} = supervisor:start_link(?MODULE, {one_for_one, [a, b, c]}),
    events(),
    crash(S3, b),
    t(ofo_restart, events()),

    %% static child management
    t(which, plain(supervisor:which_children(S3))),
    t(count, supervisor:count_children(S3)),
    t(terminate_b, supervisor:terminate_child(S3, b)),
    t(stop_event, events()),
    t(which_after_terminate, plain(supervisor:which_children(S3))),
    t(count_after_terminate, supervisor:count_children(S3)),
    t(terminate_again, supervisor:terminate_child(S3, b)),
    t(terminate_missing, supervisor:terminate_child(S3, zzz)),
    t(delete_running, supervisor:delete_child(S3, a)),
    t(restart_running, supervisor:restart_child(S3, a)),
    t(restart_b, element(1, supervisor:restart_child(S3, b))),
    t(restart_event, events()),
    t(delete_b_running, supervisor:delete_child(S3, b)),
    t(terminate_for_delete, supervisor:terminate_child(S3, b)),
    t(delete_b, supervisor:delete_child(S3, b)),
    t(delete_missing, supervisor:delete_child(S3, b)),
    t(restart_missing, supervisor:restart_child(S3, b)),
    events(),
    t(start_child, element(1, supervisor:start_child(S3, spec(d)))),
    t(start_child_event, events()),
    t(start_dup_running, element(1, supervisor:start_child(S3, spec(d)))),
    t(start_bad, supervisor:start_child(S3, {bad, spec})),
    t(which_after_start, plain(supervisor:which_children(S3))),
    t(terminate_d, supervisor:terminate_child(S3, d)),
    events(),
    t(start_dup_stopped, supervisor:start_child(S3, spec(d))),
    t(delete_all, [supervisor:delete_child(S3, X) || X <- [d]]),

    %% map specs: defaults, and a transient child that exits normally stays
    {ok, S4} = supervisor:start_link(?MODULE, {map_flags, [m1, m2]}),
    events(),
    t(map_which, plain(supervisor:which_children(S4))),
    t(map_count, supervisor:count_children(S4)),
    stop_child(S4, m2),
    t(transient_normal, events()),
    t(transient_which, plain(supervisor:which_children(S4))),
    t(transient_count, supervisor:count_children(S4)),
    t(transient_restart, element(1, supervisor:restart_child(S4, m2))),
    events(),
    t(supervisor_child, plain(supervisor:which_children(S4))),

    %% a worker that is not a worker spec: supervisors count apart
    {ok, S5} = supervisor:start_link(?MODULE, {nested, S4}),
    events(),
    t(nested_count, supervisor:count_children(S5)),
    t(nested_which, element(3, hd(supervisor:which_children(S5)))),

    %% invalid map specs
    t(bad_map_start, start_error(?MODULE, {bad_specs, [#{id => x}]})),
    t(bad_map_restart, start_error(?MODULE, {bad_specs, [#{id => x, start => {?MODULE, start_worker, [x, self()]}, restart => sometimes}]})),
    t(bad_map_type, start_error(?MODULE, {bad_specs, [#{id => x, start => {?MODULE, start_worker, [x, self()]}, type => dancer}]})),
    t(dup_ids, start_error(?MODULE, {bad_specs, [spec(x), spec(x)]})),

    %% sys works on a supervisor
    t(sys_suspend, sys:suspend(S4)),
    t(sys_resume, sys:resume(S4)),
    t(sys_status, element(1, sys:get_status(S4))),

    io:format("supervisor_strategies_ok~n").

t(Tag, Value) -> io:format("~w: ~w~n", [Tag, Value]).

%% Pids differ per run; keep the shape.
plain(List) ->
    [{Id, case Pid of P when is_pid(P) -> pid; Other -> Other end, Type, Mods}
     || {Id, Pid, Type, Mods} <- List].

start_error(Mod, Arg) ->
    process_flag(trap_exit, true),
    Result = case supervisor:start_link(Mod, Arg) of
        {error, Reason} -> element(1, Reason);
        Other -> Other
    end,
    process_flag(trap_exit, false),
    Result.

%% Events from the workers, in arrival order.
events() ->
    receive E -> [E | events()] after 200 -> [] end.

crash(Sup, Id) ->
    {Id, Pid, _, _} = lists:keyfind(Id, 1, supervisor:which_children(Sup)),
    exit(Pid, kill),
    timer:sleep(50).

stop_child(Sup, Id) ->
    {Id, Pid, _, _} = lists:keyfind(Id, 1, supervisor:which_children(Sup)),
    Pid ! stop_normally,
    timer:sleep(50).

stop_sup(Sup) ->
    unlink(Sup),
    MRef = monitor(process, Sup),
    exit(Sup, shutdown),
    receive {'DOWN', MRef, process, Sup, _} -> ok end.

spec(Id) ->
    {Id, {?MODULE, start_worker, [Id, whereis(sup_test_main)]}, permanent, 5000, worker, [?MODULE]}.

%% supervisor callback
init({Strategy, Ids}) when Strategy =:= one_for_all; Strategy =:= rest_for_one;
                           Strategy =:= one_for_one ->
    {ok, {{Strategy, 10, 10}, [spec(Id) || Id <- Ids]}};
init({map_flags, Ids}) ->
    {ok, {#{strategy => one_for_one, intensity => 10, period => 10},
          [#{id => Id, start => {?MODULE, start_worker, [Id, whereis(sup_test_main)]},
             restart => transient} || Id <- Ids]}};
init({nested, Sup}) ->
    {ok, {#{intensity => 10},
          [#{id => inner, start => {supervisor, start_link, [?MODULE, {one_for_one, []}]},
             type => supervisor}, #{id => w, start => {?MODULE, start_worker, [w, Sup]}}]}};
init({bad_specs, Specs}) ->
    {ok, {{one_for_one, 1, 5}, Specs}}.

%% workers: trap exits to report how they were stopped
%% The worker reports before it acknowledges, so reports keep start order.
start_worker(Id, Report) ->
    proc_lib:start_link(?MODULE, worker_loop, [Id, Report]).

worker_loop(Id, Report) ->
    process_flag(trap_exit, true),
    Report ! {started, Id},
    proc_lib:init_ack({ok, self()}),
    worker_receive(Id, Report).

worker_receive(Id, Report) ->
    receive
        stop_normally -> exit(normal);
        {'EXIT', _From, Reason} -> Report ! {stopped, Id, Reason}, exit(Reason);
        _ -> worker_receive(Id, Report)
    end.

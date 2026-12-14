%% EXPECT: supervisor_temporary_children_ok
%% Poolboy compatibility: one temporary template, PID management and shutdown.
-module(supervisor_temporary_children).
-export([test/0, init/1, start_worker/2]).

test() ->
    {ok, Sup} = supervisor:start_link(?MODULE, {self(), infinity}),
    [] = supervisor:which_children(Sup),
    {ok, undefined} = supervisor:start_child(Sup, [ignore]),
    {error, unavailable} = supervisor:start_child(Sup, [unavailable]),
    [] = supervisor:which_children(Sup),
    {ok, Worker, immediate} = supervisor:start_child(Sup, [immediate]),
    [{undefined, Worker, worker, [?MODULE]}] = supervisor:which_children(Sup),
    {error, simple_one_for_one} = supervisor:terminate_child(Sup, child),
    {error, not_found} = supervisor:terminate_child(Sup, self()),
    WorkerRef = monitor(process, Worker),
    ok = supervisor:terminate_child(Sup, Worker),
    down(WorkerRef, Worker, shutdown),
    [] = supervisor:which_children(Sup),
    ok = supervisor:terminate_child(Sup, Worker),

    {ok, Crash, immediate} = supervisor:start_child(Sup, [immediate]),
    CrashRef = monitor(process, Crash),
    exit(Crash, kill),
    down(CrashRef, Crash, killed),
    wait_empty(Sup, erlang:monotonic_time(millisecond) + 2000),

    unlink(Sup),
    SupRef = monitor(process, Sup),
    exit(Sup, shutdown),
    down(SupRef, Sup, shutdown),
    shutdown_with_linked_parent(),
    force_shutdown(),
    io:format("supervisor_temporary_children_ok~n"),
    ok.

shutdown_with_linked_parent() ->
    Test = self(),
    {Parent, PRef} = spawn_monitor(fun() ->
        {ok, Sup} = supervisor:start_link(?MODULE, {Test, 1 bsl 33}),
        {ok, W1, coordinated} = supervisor:start_child(Sup, [coordinated]),
        {ok, W2, coordinated} = supervisor:start_child(Sup, [coordinated]),
        Test ! {workers_ready, Sup, W1, W2},
        receive finish_parent -> ok end
    end),
    receive
        {workers_ready, Sup, W1, W2} ->
            Ref1 = monitor(process, W1),
            Ref2 = monitor(process, W2),
            SupRef = monitor(process, Sup),
            Parent ! finish_parent,
            down(PRef, Parent, normal),
            %% Both workers must receive shutdown before either can finish cleanup.
            started_shutdown(W1),
            started_shutdown(W2),
            W1 ! finish_shutdown,
            W2 ! finish_shutdown,
            down(Ref1, W1, shutdown),
            down(Ref2, W2, shutdown),
            down(SupRef, Sup, normal)
    after 2000 -> error(workers_not_ready)
    end.

force_shutdown() ->
    {ok, Sup} = supervisor:start_link(?MODULE, {self(), 50}),
    {ok, Worker, stubborn} = supervisor:start_child(Sup, [stubborn]),
    WRef = monitor(process, Worker),
    SRef = monitor(process, Sup),
    unlink(Sup),
    exit(Sup, shutdown),
    down(WRef, Worker, killed),
    down(SRef, Sup, shutdown).

init({Parent, Shutdown}) ->
    {ok, {{simple_one_for_one, 0, 1},
          [{child, {?MODULE, start_worker, [Parent]}, temporary, Shutdown, worker, [?MODULE]}]}}.

start_worker(_Parent, ignore) -> ignore;
start_worker(_Parent, unavailable) -> {error, unavailable};
start_worker(Parent, Mode) ->
    Sup = self(),
    Pid = spawn_link(fun() ->
        process_flag(trap_exit, true),
        Sup ! {ready, self()},
        worker(Sup, Parent, Mode)
    end),
    receive {ready, Pid} -> {ok, Pid, Mode} end.

worker(Sup, Parent, Mode) ->
    receive
        {'EXIT', Sup, shutdown} ->
            case Mode of
                coordinated ->
                    Parent ! {started_shutdown, self()},
                    receive finish_shutdown -> ok end;
                immediate -> ok;
                stubborn -> worker(Sup, Parent, Mode)
            end,
            exit(shutdown)
    end.

started_shutdown(Pid) ->
    receive {started_shutdown, Pid} -> ok
    after 2000 -> error({shutdown_not_signalled, Pid})
    end.

down(Ref, Pid, Reason) ->
    receive {'DOWN', Ref, process, Pid, Actual} -> Reason = Actual, ok
    after 2000 -> error({exit_not_observed, Pid})
    end.

wait_empty(Sup, Deadline) ->
    case supervisor:which_children(Sup) of
        [] -> ok;
        _ ->
            true = erlang:monotonic_time(millisecond) < Deadline,
            wait_empty(Sup, Deadline)
    end.

-module(process_info).
-export([test/0]).
%% EXPECT: process_info_ok

%% Tests for process_info/1 and process_info/2.

id(I) -> I.

test() ->
    %% ---- Single-item /2 form ----

    %% message_queue_len, empty mailbox
    {message_queue_len, 0} = process_info(self(), message_queue_len),

    %% message_queue_len, after sending messages to self
    self() ! id(a),
    self() ! id(b),
    self() ! id(c),
    {message_queue_len, 3} = process_info(self(), message_queue_len),

    %% messages item: list of terms in the mailbox
    {messages, [a, b, c]} = process_info(self(), messages),

    %% Drain the mailbox
    a = receive M1 -> M1 after 1000 -> timeout end,
    b = receive M2 -> M2 after 1000 -> timeout end,
    c = receive M3 -> M3 after 1000 -> timeout end,
    {message_queue_len, 0} = process_info(self(), message_queue_len),
    {messages, []} = process_info(self(), messages),

    %% Boolean + atom-valued items
    {trap_exit, false} = process_info(self(), trap_exit),
    {status, running} = process_info(self(), status),

    %% Integer-valued items: value varies, just check the shape
    {reductions, Reds} = process_info(self(), reductions),
    true = id(is_integer(Reds)),
    {heap_size, HS} = process_info(self(), heap_size),
    true = id(is_integer(HS)),
    {memory, Mem} = process_info(self(), memory),
    true = id(is_integer(Mem)),

    %% Lists of pids
    {links, Links} = process_info(self(), links),
    true = id(is_list(Links)),
    {monitors, Monitors} = process_info(self(), monitors),
    true = id(is_list(Monitors)),
    {monitored_by, MonBy} = process_info(self(), monitored_by),
    true = id(is_list(MonBy)),

    %% Dictionary
    undefined = put(foo, 42),
    {dictionary, Dict} = process_info(self(), dictionary),
    true = id(is_list(Dict)),
    {foo, 42} = id(lists:keyfind(foo, 1, Dict)),
    erase(foo),

    %% Stub items still return sensible shapes
    {group_leader, GL} = process_info(self(), group_leader),
    true = id(is_pid(GL)),
    {priority, normal} = process_info(self(), priority),

    %% OTP's single-item query must not look like a name tuple when unset.
    [] = erlang:process_info(self(), registered_name),

    %% ---- List-arg /2 form ----

    L1 = process_info(self(), [message_queue_len, status, trap_exit]),
    [{message_queue_len, 0}, {status, running}, {trap_exit, false}] = L1,
    [{registered_name, []}] = erlang:process_info(self(), [registered_name]),

    %% Empty item list → empty result
    [] = process_info(self(), []),

    %% ---- /1 form (all items) ----

    Info = process_info(self()),
    true = id(is_list(Info)),
    {message_queue_len, 0} = id(lists:keyfind(message_queue_len, 1, Info)),
    {status, running} = id(lists:keyfind(status, 1, Info)),
    {trap_exit, false} = id(lists:keyfind(trap_exit, 1, Info)),
    %% registered_name is omitted from /1 when unset
    false = id(lists:keyfind(registered_name, 1, Info)),

    %% ---- Unknown item raises badarg ----

    try process_info(self(), totally_bogus_item) of
        _ -> erlang:error(expected_badarg)
    catch
        error:badarg -> ok
    end,

    check_other_process(),
    %% Each form must work as the first query after DOWN, without polling.
    check_after_down(all_info, fun erlang:process_info/1, 256),
    check_after_down(scalar, fun(P) -> erlang:process_info(P, registered_name) end, 256),
    check_after_down(list, fun(P) -> erlang:process_info(P, [registered_name]) end, 256),
    check_after_down(empty_list, fun(P) -> erlang:process_info(P, []) end, 256),
    io:format("process_info_ok~n"),
    ok.

check_other_process() ->
    Parent = self(),
    {Pid, Ref} = spawn_monitor(fun() ->
        Parent ! id(ready),
        receive
            check -> Parent ! id(checked)
        after 5000 -> ok
        end
    end),
    ready = receive R -> R after 5000 -> timeout end,
    {message_queue_len, 0} = process_info(Pid, message_queue_len),
    {links, []} = process_info(Pid, links),
    [] = erlang:process_info(Pid, registered_name),
    true = register(process_info_worker, Pid),
    {registered_name, process_info_worker} = erlang:process_info(Pid, registered_name),
    Pid ! id(check),
    checked = receive R2 -> R2 after 5000 -> timeout end,
    await_down(Pid, Ref),
    undefined = process_info(Pid, message_queue_len),
    ok.

check_after_down(_, _, 0) -> ok;
check_after_down(Form, Query, N) ->
    {Pid, Ref} = spawn_monitor(fun() -> receive stop -> ok end end),
    true = register(process_info_worker, Pid),
    %% The first of several DOWNs can arrive while exit cleanup is ongoing.
    Refs = [Ref | [erlang:monitor(process, Pid) || _ <- lists:seq(2, 64)]],
    Pid ! stop,
    First = receive
        {'DOWN', DownRef, process, Pid, normal} -> DownRef
    after 5000 -> erlang:error(worker_exit_timeout)
    end,
    {Form, undefined} = {Form, Query(Pid)},
    true = lists:member(First, Refs),
    lists:foreach(fun(Other) -> await_down(Pid, Other) end, lists:delete(First, Refs)),
    check_after_down(Form, Query, N - 1).

await_down(Pid, Ref) ->
    receive
        {'DOWN', Ref, process, Pid, normal} -> ok
    after 5000 -> erlang:error(worker_exit_timeout)
    end.

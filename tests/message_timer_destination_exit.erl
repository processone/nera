%% EXPECT: message_timer_destination_exit_ok
%% A monitor DOWN must not overtake cancellation of timers addressed to the dead pid.
-module(message_timer_destination_exit).
-export([test/0]).

test() ->
    {Normal, NormalMon} = spawn_monitor(fun wait_for_stop/0),
    true = register(message_timer_recipient, Normal),
    Named = erlang:start_timer(60000, message_timer_recipient, named),
    assert_pending(start_timers(Normal)),
    NormalTimers = start_timers(Normal),
    Normal ! stop,
    down(NormalMon, Normal, normal),
    assert_cancelled(NormalTimers),
    true = is_integer(erlang:cancel_timer(Named)),
    assert_cancelled(start_timers(Normal)),

    {Killed, KilledMon} = spawn_monitor(fun wait_for_stop/0),
    KilledTimers = start_timers(Killed),
    true = exit(Killed, kill),
    down(KilledMon, Killed, killed),
    assert_cancelled(KilledTimers),

    Parent = self(),
    LinkOwner = spawn(fun () ->
                Linked = spawn_link(fun wait_for_stop/0),
                Parent ! {linked_recipient, Linked},
                receive
                    stop -> exit(link_failed)
                end
            end),
    receive
        {linked_recipient, Pid} ->
            Mon = monitor(process, Pid),
            Timers = start_timers(Pid),
            LinkOwner ! stop,
            down(Mon, Pid, link_failed),
            assert_cancelled(Timers)
    after
        5000 -> error(no_linked_recipient)
    end,
    io:format("message_timer_destination_exit_ok~n"),
    ok.

wait_for_stop() ->
    receive
        stop -> ok
    end.

start_timers(Pid) -> {erlang:send_after(60000, Pid, send), erlang:start_timer(60000, Pid, timeout)}.

down(Mon, Pid, Reason) ->
    receive
        {'DOWN', Mon, process, Pid, Reason} -> ok
    after
        5000 -> error({no_down, Reason})
    end.

assert_pending({Send, Start}) ->
    true = is_integer(erlang:cancel_timer(Send)),
    true = is_integer(erlang:cancel_timer(Start)),
    ok.

assert_cancelled({Send, Start}) ->
    {false, false} = {erlang:cancel_timer(Send), erlang:cancel_timer(Start)},
    ok.

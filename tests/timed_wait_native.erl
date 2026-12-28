%% EXPECT: timed_wait_native_ok
%% The timed waits behind inet:gethostbyname/3 and gen_tcp:connect/4 are
%% Nera's own Erlang (nera_wait, the connect helper), so this runs on Nera
%% only. A result that lands at or after the deadline is a timeout whatever it
%% is, nothing stale is left in the caller's mailbox, and a helper whose
%% caller never answers, or exits, does not outlive its budget.
-module(timed_wait_native).
-export([test/0]).

test() ->
    ok = timeout_returns_without_waiting(),
    ok = late_results_are_timeouts(30),
    ok = infinity_waits_for_the_result(),
    ok = discard_drops_only_tagged_replies(),
    ok = helper_ends_when_caller_exits(),
    ok = helper_ends_at_deadline_without_a_reply(),
    ok = refused_port_with_no_time_left_is_a_timeout(),
    io:format("timed_wait_native_ok~n").

%% The callback cannot finish before the deadline. Whether the timer wins or
%% the caller sees the late reply, the result must be timeout. A test report
%% to the caller PID would bypass the alias and race the mailbox assertion.
late_results_are_timeouts(0) -> ok;
late_results_are_timeouts(N) ->
    {error, timeout} = finish_at_deadline(fun() -> value end),
    {error, timeout} = finish_at_deadline(fun() -> erlang:error(boom) end),
    receive Stale -> exit({stale_message, Stale}) after 20 -> ok end,
    late_results_are_timeouts(N - 1).

finish_at_deadline(Finish) ->
    nera_wait:within(40, fun(Deadline) ->
        await_deadline(Deadline),
        Finish()
    end).

await_deadline(Deadline) ->
    case Deadline - erlang:monotonic_time(millisecond) of
        Left when Left > 0 ->
            receive after Left -> await_deadline(Deadline) end;
        _ -> ok
    end.

infinity_waits_for_the_result() ->
    value = nera_wait:within(infinity, fun(infinity) -> receive after 50 -> value end end),
    ok = try nera_wait:within(infinity, fun(_) -> erlang:error(boom) end)
         catch error:boom -> ok end.

%% A helper started for a caller that exits before replying must end.
helper_ends_when_caller_exits() ->
    Caller = spawn(fun() -> receive never -> ok end end),
    Helper = start_helper(Caller, erlang:monotonic_time(millisecond) + 60000),
    Monitor = erlang:monitor(process, Helper),
    exit(Caller, kill),
    receive {'DOWN', Monitor, process, Helper, _} -> ok after 2000 -> exit(helper_stranded) end.

%% A caller that stays alive but never answers is waited for until the deadline.
helper_ends_at_deadline_without_a_reply() ->
    Deadline = erlang:monotonic_time(millisecond) + 200,
    Helper = start_helper(self(), Deadline),
    Monitor = erlang:monitor(process, Helper),
    receive {'DOWN', Monitor, process, Helper, _} -> ok after 3000 -> exit(helper_stranded) end,
    true = erlang:monotonic_time(millisecond) >= Deadline - 5,
    ok.

start_helper(Parent, Deadline) ->
    spawn(fun() ->
        gen_tcp:helper_main(Parent, make_ref(), {127, 0, 0, 1}, 9, [], Deadline, fun() -> ok end)
    end).

%% With no time left the connect is not attempted: the answer is timeout,
%% not the refusal the closed port would give.
refused_port_with_no_time_left_is_a_timeout() ->
    {ok, L} = gen_tcp:listen(0, [{ip, {127, 0, 0, 1}}]),
    {ok, Port} = inet:port(L),
    ok = gen_tcp:close(L),
    {error, timeout} = gen_tcp:connect({127, 0, 0, 1}, Port, [], 0),
    ok.

%% The same sender's acknowledgement orders both replies before revocation.
%% The unrelated tuple between them must survive despite having the same shape.
discard_drops_only_tagged_replies() ->
    Self = self(),
    Target = spawn(fun() -> receive stop -> ok end end),
    Alias = erlang:monitor(process, Target, [{alias, demonitor}]),
    Other = make_ref(),
    spawn(fun() ->
        Alias ! {Alias, first},
        Self ! {Other, keep},
        Alias ! {Alias, second},
        Self ! {Other, sent}
    end),
    receive {Other, sent} -> ok after 2000 -> exit(no_send) end,
    true = erlang:demonitor(Alias, [flush]),
    ok = nera_wait:discard(Alias),
    receive {Alias, Reply} -> exit({tagged_reply_kept, Reply}) after 0 -> ok end,
    receive {Other, keep} -> ok after 0 -> exit(unrelated_mail_consumed) end,
    exit(Target, kill),
    ok.

%% A helper that never answers is given up on at the deadline: the call
%% returns within a bound that is generous for a 50 ms budget, so a caller
%% that waited for the helper to end (it cannot, it is blocked for good) would
%% be caught by the watchdog. This is a bounded-return check; it does not
%% measure how little time the cleanup adds.
timeout_returns_without_waiting() ->
    Self = self(),
    Caller = spawn(fun() ->
        Self ! {returned, nera_wait:within(50, fun(_) -> receive never -> ok end end)}
    end),
    receive
        {returned, {error, timeout}} -> ok
    after 1000 ->
        exit(Caller, kill),
        exit(call_did_not_return)
    end.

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

%% The fun answers at the deadline, so its reply and the caller's timer race.
%% The fun reports the time it answered; an answer made before the deadline may
%% be returned, one made at or after it must come back as timeout, for a value
%% and for a raise alike (a helper stopped before answering gives timeout),
%% and nothing may be left in the mailbox.
late_results_are_timeouts(0) -> ok;
late_results_are_timeouts(N) ->
    Self = self(),
    Answer = fun(D, Finish) ->
        receive after max(0, D - erlang:monotonic_time(millisecond)) -> ok end,
        Self ! {answered, D, erlang:monotonic_time(millisecond)},
        Finish()
    end,
    Value = nera_wait:within(40, fun(D) -> Answer(D, fun() -> value end) end),
    ok = check(Value, value),
    Raised = try nera_wait:within(40, fun(D) -> Answer(D, fun() -> erlang:error(boom) end) end)
             catch error:boom -> raised end,
    ok = check(Raised, raised),
    receive Stale -> exit({stale_message, Stale}) after 20 -> ok end,
    late_results_are_timeouts(N - 1).

check(Result, Answer) ->
    receive
        {answered, D, At} when At >= D ->
            {error, timeout} = Result,
            ok;
        {answered, _, _} ->
            true = lists:member(Result, [Answer, {error, timeout}]),
            ok
    after 1 ->
        %% The helper was stopped before it answered.
        {error, timeout} = Result,
        ok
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

%% A reply admitted before the alias was revoked is dropped, and mail of any
%% other shape stays.
discard_drops_only_tagged_replies() ->
    Self = self(),
    Target = spawn(fun() -> receive stop -> ok end end),
    Alias = erlang:monitor(process, Target, [{alias, demonitor}]),
    self() ! unrelated,
    Sender = spawn(fun() -> Alias ! {Alias, late}, Self ! sent end),
    receive sent -> ok after 2000 -> exit(no_send) end,
    erlang:demonitor(Alias, [flush]),
    nera_wait:discard(Alias),
    receive {Alias, _} -> exit(tagged_reply_kept) after 20 -> ok end,
    receive unrelated -> ok after 0 -> exit(unrelated_mail_consumed) end,
    _ = Sender,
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

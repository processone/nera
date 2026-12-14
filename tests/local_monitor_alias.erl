%% EXPECT: local_monitor_alias_ok
%% NERA-573: only a local demonitor alias is routable, through each send path.
-module(local_monitor_alias).
-export([test/0]).

test() ->
    Caller = self(),
    Target = spawn(fun() -> server(Caller) end),
    active_sends(Target),
    closed_sends(Target),
    pending_exits_are_not_receive_candidates(Target),
    alias_input_checks(Target),
    server_down(Target),
    io:format("local_monitor_alias_ok~n"),
    ok.

active_sends(Target) ->
    Ref = dynamic_bif(monitor, [process, Target, [{alias, demonitor}]]),
    true = is_reference(Ref),
    Target ! {send_to_alias, Ref},
    receive
        Message1 -> {bang, Ref} = Message1
    after 5000 -> error(no_fused_reply)
    end,
    receive Message2 -> send_two = Message2 after 5000 -> error(no_send_two) end,
    receive Message3 -> send_three = Message3 after 5000 -> error(no_send_three) end,
    receive Message4 -> sent = Message4 after 5000 -> error(no_ack) end,
    Caller = self(),
    first = (Caller ! first),
    second = (Ref ! second),
    third = (Caller ! third),
    [first, second, third] = [receive Message -> Message after 5000 -> error(no_self_mail) end
                              || _ <- [1, 2, 3]],
    true = demonitor(Ref),
    {monitors, []} = process_info(self(), monitors),
    {monitored_by, []} = process_info(Target, monitored_by).

closed_sends(Target) ->
    Ref = monitor(process, Target, [{alias, demonitor}]),
    true = demonitor(Ref, [flush, info]),
    false = demonitor(Ref, [info]),
    {closed, Ref} = (Ref ! {closed, Ref}),
    closed = erlang:send(Ref, closed),
    ok = erlang:send(Ref, closed, [nosuspend]),
    Inactive = make_ref(),
    inactive = (Inactive ! inactive),
    {messages, []} = process_info(self(), messages).

%% A trapping self-signal queues without yielding. The alias self-send exposes
%% that inbox prefix on the same slice, before scheduler signal classification.
pending_exits_are_not_receive_candidates(Target) ->
    Self = self(),
    Old = process_flag(trap_exit, true),
    Ref = monitor(process, Target, [{alias, demonitor}]),
    true = exit(Self, before_peek),
    first_reply = (Ref ! first_reply),
    first_reply = receive First -> First after 0 -> error(no_reply_at_peek) end,
    receive {'EXIT', Self, before_peek} -> ok after 5000 -> error(lost_first_exit) end,
    unmatched = (Self ! unmatched),
    true = exit(Self, before_next),
    second_reply = (Ref ! second_reply),
    receive
        {'EXIT', Self, before_next} -> error(unprocessed_exit_visible_at_next);
        second_reply -> ok
    after 0 -> error(no_reply_at_next)
    end,
    receive unmatched -> ok after 0 -> error(unrelated_message_lost) end,
    %% The only resident slot is still hidden. The untimed receive must wake
    %% for its scheduler classification without a new inbox push or timer.
    receive {'EXIT', Self, before_next} -> ok end,
    true = demonitor(Ref),
    true = process_flag(trap_exit, Old).

alias_input_checks(Target) ->
    badarg = monitor_error(process, Target, []),
    badarg = monitor_error(process, Target, [{alias, reply_demonitor}]),
    badarg = monitor_error(process, Target, [{alias, demonitor} | invalid]),
    badarg = monitor_error(process, Target, [{alias, demonitor}, {alias, demonitor}]),
    badarg = monitor_error(port, Target, [{alias, demonitor}]),
    badarg = monitor_error(process, not_a_pid, [{alias, demonitor}]),
    SelfRef = monitor(process, self(), [{alias, demonitor}]),
    ignored = (SelfRef ! ignored),
    false = demonitor(SelfRef, [info]),
    {messages, []} = process_info(self(), messages),
    {monitors, []} = process_info(self(), monitors),
    {monitored_by, []} = process_info(Target, monitored_by).

server_down(Target) ->
    Ref = monitor(process, Target, [{alias, demonitor}]),
    Target ! {final_reply, Ref},
    receive Any -> last = Any after 5000 -> error(no_final_reply) end,
    down(Target, Ref, normal),
    ignored = (Ref ! ignored),
    {monitors, []} = process_info(self(), monitors),
    DeadRef = monitor(process, Target, [{alias, demonitor}]),
    down(Target, DeadRef, noproc),
    ignored = (DeadRef ! ignored),
    {'EXIT', {noproc, {gen_server, call, [Target, ping, invalid]}}} =
        (catch gen_server:call(Target, ping, invalid)),
    {messages, []} = process_info(self(), messages).

down(Target, Ref, Reason) ->
    receive {'DOWN', Ref, process, Target, Reason} -> ok after 5000 -> error(no_down) end.

monitor_error(Type, Target, Options) ->
    try monitor(Type, Target, Options)
    catch error:Reason -> Reason
    end.

dynamic_bif(Function, Args) -> apply(erlang, Function, Args).

server(Caller) ->
    receive
        {send_to_alias, Ref} ->
            {bang, Ref} = (Ref ! {bang, Ref}),
            send_two = erlang:send(Ref, send_two),
            ok = erlang:send(Ref, send_three, [noconnect]),
            Caller ! sent,
            server(Caller);
        {final_reply, Ref} -> last = (Ref ! last), ok
    end.

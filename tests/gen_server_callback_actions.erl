-module(gen_server_callback_actions).
-behaviour(gen_server).
-export([test/0, init/1, handle_call/3, handle_cast/2, handle_info/2,
         handle_continue/2, terminate/2]).

%% EXPECT: gen_server_callback_actions_ok

%% OTP's gen_server action/0 contract: continuations and custom zero timers
%% precede queued messages; legacy timeouts are cancelled by them.
test() ->
    continuation(),
    timeouts(),
    hibernation(),
    invalid_actions(),
    out_of_range_deadlines(),
    io:format("gen_server_callback_actions_ok~n"),
    ok.

continuation() ->
    {ok, Pid} = gen_server:start(?MODULE, {self(), {continue, load}}, []),
    loaded = gen_server:call(Pid, phase),
    event(Pid, {continue, load}),
    event(Pid, {continue, finish}),
    event(Pid, queued),
    ok = gen_server:call(Pid, stop),
    io:format("continuations ran in order before the queued message~n").

timeouts() ->
    %% Anchor Nera's clock before the idle timeout, so the later absolute
    %% timestamp would miss the control timer if used as a relative delay.
    _ = erlang:monotonic_time(millisecond),
    {ok, Pid} = gen_server:start(?MODULE, {self(), infinity}, []),
    ok = gen_server:cast(Pid, {arm, 250}),
    event(Pid, timeout),
    ok = gen_server:call(Pid, {queue_and_arm, 0}),
    event(Pid, queued),
    ok = gen_server:call(Pid, {queue_and_arm, {timeout, 0, immediate}}),
    event(Pid, immediate),
    event(Pid, queued),
    ok = gen_server:call(Pid, {queue_and_arm, {timeout, 10, cancelled}}),
    event(Pid, queued),
    Deadline = erlang:monotonic_time(millisecond) + 35,
    ok = gen_server:call(Pid, {arm, {timeout, Deadline, {deadline, Deadline}, {abs, true}}}),
    Control = erlang:start_timer(150, Pid, control),
    event(Pid, {deadline, Deadline}),
    event(Pid, {timeout, Control, control}),
    Past = erlang:monotonic_time(millisecond) - 25,
    ok = gen_server:call(Pid, {arm, {timeout, Past, {deadline, Past}, [{abs, true}]}}),
    event(Pid, {deadline, Past}),
    ok = gen_server:call(Pid, stop),
    io:format("idle and absolute timeouts fired; mailbox precedence and cancellation matched OTP~n").

hibernation() ->
    {ok, Pid} = gen_server:start(?MODULE, {self(), cache}, []),
    Active = waiting_heap(Pid, erlang:monotonic_time(millisecond) + 2000),
    ok = gen_server:call(Pid, park),
    Parked = waiting_heap(Pid, erlang:monotonic_time(millisecond) + 2000),
    true = Parked < Active,
    parked = gen_server:call(Pid, phase),
    ok = gen_server:call(Pid, {arm, {hibernate, 20, wake_on_timer, [{abs, false}]}}),
    event(Pid, wake_on_timer),
    parked = gen_server:call(Pid, phase),
    ok = gen_server:call(Pid, stop),
    io:format("hibernation reduced the heap from ~p to ~p words and woke on a call and a timer~n",
              [Active, Parked]).

waiting_heap(Pid, Deadline) ->
    case erlang:process_info(Pid, [status, heap_size]) of
        [{status, waiting}, {heap_size, Words}] -> Words;
        Info ->
            case erlang:monotonic_time(millisecond) < Deadline of
                true -> receive after 1 -> waiting_heap(Pid, Deadline) end;
                false -> error({not_waiting, Info})
            end
    end.

invalid_actions() ->
    Owner = self(),
    Old = {Owner, idle},
    New = {Owner, uncommitted},
    {error, {bad_return_value, {ok, Old, {continue}}}} =
        gen_server:start(?MODULE, {Owner, {continue}}, []),
    {ok, Caller} = gen_server:start(?MODULE, {Owner, infinity}, []),
    Request = {bad_reply, not_a_timeout},
    CallReason = {bad_return_value, {reply, accepted, New, not_a_timeout}},
    try gen_server:call(Caller, Request) of
        Reply -> error({unexpected_reply, Reply})
    catch
        exit:{CallReason, {gen_server, call, [Caller, Request]}} -> ok
    end,
    event(Caller, {terminate, CallReason, idle}),
    {ok, Caster} = gen_server:start(?MODULE, {Owner, infinity}, []),
    CastRef = monitor(process, Caster),
    BadTimeout = {timeout, -1, never},
    ok = gen_server:cast(Caster, {arm, BadTimeout}),
    stopped(Caster, CastRef, {bad_return_value, {noreply, Old, BadTimeout}}),
    {ok, Continues} = gen_server:start(?MODULE, {Owner, infinity}, []),
    ContinueRef = monitor(process, Continues),
    Continues ! {arm, {continue, reject}},
    BadOptions = {hibernate, 0, never, [{abs, sometimes}]},
    stopped(Continues, ContinueRef, {bad_return_value, {noreply, Old, BadOptions}}),
    receive
        {_, {terminate, _, _}} = Unexpected -> error({unexpected_termination, Unexpected})
    after 0 -> ok
    end,
    io:format("invalid actions failed startup or stopped with the whole bad return and no reply~n").

%% These upper bounds assume nanosecond native monotonic units, as used by
%% Nera and the BEAM comparison in Linux CI.
out_of_range_deadlines() ->
    TooLate = 1 bsl 45,
    TooEarly = -(1 bsl 40),
    {error, {badarg, [_ | _]}} = gen_server:start(
        ?MODULE, {self(), {hibernate, TooLate, never, {abs, true}}}, []),
    rejected_timer({timeout, TooEarly, never, {abs, true}}),
    %% Adding elapsed time to this delay overflows the signed nanosecond clock.
    rejected_timer({hibernate, 9223372036854, never}),
    io:format("out-of-range timer deadlines failed with badarg before acknowledgement or reply~n").

rejected_timer(Action) ->
    {ok, Pid} = gen_server:start(?MODULE, {self(), infinity}, []),
    Request = {arm, Action},
    try gen_server:call(Pid, Request) of
        Reply -> error({unexpected_reply, Action, Reply})
    catch
        exit:{{badarg, [_ | _]}, {gen_server, call, [Pid, Request]}} -> ok
    end.

stopped(Pid, Ref, Reason) ->
    event(Pid, {terminate, Reason, idle}),
    receive
        {'DOWN', Ref, process, Pid, Reason} -> ok;
        {'DOWN', Ref, process, Pid, Other} -> error({down_reason, Reason, Other})
    after 2000 -> error({missing_down, Reason})
    end.

event(Pid, Expected) ->
    receive
        {Pid, Expected} -> ok;
        {Pid, Other} -> error({expected_event, Expected, got, Other})
    after 2000 -> error({missing_event, Expected})
    end.

init({Owner, cache}) -> {ok, {Owner, lists:seq(1, 4096)}};
init({Owner, Action}) -> {ok, {Owner, idle}, Action}.

handle_call(phase, _From, {_, Phase} = State) -> {reply, Phase, State};
handle_call(stop, _From, State) -> {stop, normal, ok, State};
handle_call(park, _From, {Owner, _Cache}) -> {reply, ok, {Owner, parked}, hibernate};
handle_call({arm, Action}, _From, State) -> {reply, ok, State, Action};
handle_call({queue_and_arm, Action}, _From, State) ->
    self() ! queued,
    {reply, ok, State, Action};
handle_call({bad_reply, Action}, _From, {Owner, _}) ->
    {reply, accepted, {Owner, uncommitted}, Action}.

handle_cast({arm, Action}, State) -> {noreply, State, Action}.

handle_info({arm, Action}, State) -> {noreply, State, Action};
handle_info({deadline, Deadline} = Info, State) ->
    true = erlang:monotonic_time(millisecond) >= Deadline,
    handle_info_event(Info, State);
handle_info(Info, State) -> handle_info_event(Info, State).

handle_info_event(Info, {Owner, _} = State) ->
    Owner ! {self(), Info},
    {noreply, State}.

handle_continue(load, {Owner, idle}) ->
    self() ! queued,
    Owner ! {self(), {continue, load}},
    {noreply, {Owner, loading}, {continue, finish}};
handle_continue(finish, {Owner, loading}) ->
    Owner ! {self(), {continue, finish}},
    {noreply, {Owner, loaded}};
handle_continue(reject, State) ->
    {noreply, State, {hibernate, 0, never, [{abs, sometimes}]}}.

terminate(normal, _State) -> ok;
terminate(Reason, {Owner, Phase}) -> Owner ! {self(), {terminate, Reason, Phase}}.

%% EXPECT: gen_statem_basic_ok
%% OTP parity for gen_statem (NERA-716 part 6): both callback modes, state
%% enter calls, reply, postpone, next_event, event, state and generic timeouts,
%% hibernate, stop_and_reply, terminate/3 and the sys protocol. The trace
%% lines are the same on BEAM.
-module(gen_statem_basic).
-export([test/0]).
-export([callback_mode/0, init/1, terminate/3]).
-export([locked/3, open/3, waiting/3, working/3, counting/3, other/3]).
-export([handle_event/4]).

%% The machine is this module in two callback modes, chosen by init's argument
%% through the process dictionary on first use.
callback_mode() ->
    case get(mode) of
        undefined -> state_functions;
        Mode -> Mode
    end.

test() ->
    process_flag(trap_exit, false),
    {ok, P} = gen_statem:start(?MODULE, {fun_mode, self()}, []),
    t(call_status, gen_statem:call(P, status)),
    t(open_postponed, begin
        gen_statem:cast(P, {code, 1}),
        gen_statem:call(P, status)
    end),
    t(unlock, gen_statem:call(P, {unlock, secret})),
    t(status_open, gen_statem:call(P, status)),
    t(lock_next_event, gen_statem:call(P, lock_via_event)),
    t(status_locked, gen_statem:call(P, status)),
    t(trace1, drain()),

    %% postpone: events wait for the state that handles them
    {ok, W} = gen_statem:start(?MODULE, {waiting, self()}, []),
    gen_statem:cast(W, one),
    gen_statem:cast(W, two),
    W ! three,
    t(postponed_replay, begin gen_statem:cast(W, go), timer:sleep(50), drain() end),

    %% timeouts
    {ok, C} = gen_statem:start(?MODULE, {counting, self()}, []),
    t(event_timeout, begin gen_statem:cast(C, arm_event), timer:sleep(100), drain() end),
    t(state_timeout, begin gen_statem:cast(C, arm_state), timer:sleep(100), drain() end),
    t(state_timeout_cancelled, begin
        gen_statem:cast(C, arm_state), gen_statem:cast(C, change), timer:sleep(100), drain() end),
    t(generic_timeout, begin gen_statem:cast(C, arm_generic), timer:sleep(100), drain() end),
    t(generic_cancel, begin gen_statem:cast(C, arm_generic), gen_statem:cast(C, cancel_generic),
                            timer:sleep(100), drain() end),
    t(zero_timeout, begin gen_statem:cast(C, zero), timer:sleep(50), drain() end),
    t(event_timeout_cancelled, begin
        gen_statem:cast(C, arm_event), gen_statem:cast(C, ping), timer:sleep(100), drain() end),
    t(hibernate, begin gen_statem:cast(C, hibernate), gen_statem:call(C, status) end),

    %% sys
    t(get_state, plain(sys:get_state(C))),
    t(replace_state, plain(sys:replace_state(C, fun({S, D}) -> {S, D#{n := 100}} end))),
    t(get_state2, plain(sys:get_state(C))),
    t(suspend, sys:suspend(C)),
    t(resume, sys:resume(C)),

    %% stop_and_reply and terminate/3
    {ok, T} = gen_statem:start(?MODULE, {fun_mode, self()}, []),
    t(stop_and_reply, gen_statem:call(T, finish)),
    t(terminated, drain_terminate()),
    t(dead, begin timer:sleep(20), is_process_alive(T) end),

    %% stop/1,3
    {ok, S1} = gen_statem:start(?MODULE, {fun_mode, self()}, []),
    t(stop, gen_statem:stop(S1)),
    t(terminate_on_stop, drain_terminate()),
    {ok, S2} = gen_statem:start(?MODULE, {fun_mode, self()}, []),
    M2 = monitor(process, S2),
    t(stop_reason, gen_statem:stop(S2, shutdown, 1000)),
    receive {'DOWN', M2, process, S2, R2} -> t(stop_down, R2) after 1000 -> t(stop_down, none) end,
    drain(),
    t(noproc, catch gen_statem:stop(S2)),
    t(call_noproc, element(1, catch gen_statem:call(S2, status))),

    %% start variants
    t(bad_init, gen_statem:start(?MODULE, stop_init, [])),
    t(ignore_init, gen_statem:start(?MODULE, ignore_init, [])),
    t(error_init, gen_statem:start(?MODULE, error_init, [])),
    {ok, N} = gen_statem:start_link({local, nera_statem_test}, ?MODULE, {fun_mode, self()}, []),
    t(named, gen_statem:call(nera_statem_test, status)),
    t(already, element(1, gen_statem:start({local, nera_statem_test}, ?MODULE, {fun_mode, self()}, []))),
    unlink(N),
    gen_statem:stop(N),

    %% handle_event_function mode with state_enter
    {ok, H} = gen_statem:start(?MODULE, {handle_event, self()}, []),
    t(enter_initial, drain()),
    t(he_call, gen_statem:call(H, get)),
    t(he_change, gen_statem:call(H, to_b)),
    t(enter_events, drain()),
    t(he_repeat, gen_statem:call(H, repeat)),
    t(repeat_events, drain()),

    %% a crash in the callback ends the machine with the exception
    {ok, B} = gen_statem:start(?MODULE, {fun_mode, self()}, []),
    MB = monitor(process, B),
    catch gen_statem:call(B, crash),
    receive {'DOWN', MB, process, B, RB} -> t(crash_reason, element(1, RB)) after 1000 -> t(crash_reason, none) end,
    t(terminate_reason, case drain_terminate() of {terminated, {R, _}} -> {terminated, R}; Other -> Other end),
    io:format("gen_statem_basic_ok~n").

t(Tag, Value) -> io:format("~w: ~w~n", [Tag, Value]).

%% Small maps print their keys in a different order on BEAM.
plain({State, Data}) -> {State, lists:sort(maps:to_list(Data))}.

drain() ->
    receive M -> [M | drain()] after 20 -> [] end.

drain_terminate() ->
    receive {terminated, _} = T -> T after 500 -> none end.

%% --- callbacks ---

init({fun_mode, Pid}) ->
    {ok, locked, #{pid => Pid, code => secret}};
init({waiting, Pid}) ->
    {ok, waiting, #{pid => Pid}};
init({counting, Pid}) ->
    {ok, counting, #{pid => Pid, n => 0}};
init({handle_event, Pid}) ->
    put(mode, [handle_event_function, state_enter]),
    {ok, a, #{pid => Pid}};
init(stop_init) -> {stop, init_stopped};
init(ignore_init) -> ignore;
init(error_init) -> {error, init_error}.

terminate(Reason, _State, #{pid := Pid}) ->
    Pid ! {terminated, Reason},
    ok.

%% state_functions mode
locked({call, From}, status, _Data) ->
    {keep_state_and_data, [{reply, From, locked}]};
locked({call, From}, {unlock, Code}, #{code := Code} = Data) ->
    {next_state, open, Data, [{reply, From, unlocked}]};
locked({call, From}, {unlock, _}, _Data) ->
    {keep_state_and_data, [{reply, From, wrong_code}]};
locked({call, From}, finish, Data) ->
    {stop_and_reply, normal, [{reply, From, finishing}], Data};
locked({call, _From}, crash, _Data) ->
    erlang:error(boom);
locked(cast, {code, _}, _Data) ->
    {keep_state_and_data, [postpone]};
locked({call, From}, lock_via_event, _Data) ->
    {keep_state_and_data, [{reply, From, ok}]}.

open({call, From}, status, #{pid := Pid}) ->
    Pid ! {open_status, requested},
    {keep_state_and_data, [{reply, From, open}]};
open({call, From}, lock_via_event, Data) ->
    {next_state, open, Data, [{reply, From, ok}, {next_event, internal, lock}]};
open(internal, lock, Data) ->
    {next_state, locked, Data};
open(cast, {code, N}, #{pid := Pid}) ->
    Pid ! {code_after_open, N},
    keep_state_and_data;
open({call, From}, {unlock, _}, _Data) ->
    {keep_state_and_data, [{reply, From, already_open}]}.

waiting(cast, go, #{pid := Pid} = Data) ->
    Pid ! going,
    {next_state, working, Data};
waiting(_Type, _Event, _Data) ->
    {keep_state_and_data, [postpone]}.

working(_Type, _Event, _Data) ->
    keep_state_and_data.

other(Type, Event, Data) ->
    counting(Type, Event, Data).

counting(cast, arm_event, #{pid := Pid}) ->
    Pid ! armed_event,
    {keep_state_and_data, [{timeout, 30, event_fired}]};
counting(cast, ping, #{n := N} = Data) ->
    {keep_state, Data#{n := N + 1}};
counting(timeout, Msg, #{pid := Pid}) ->
    Pid ! {event_timeout, Msg},
    keep_state_and_data;
counting(cast, arm_state, #{pid := Pid}) ->
    Pid ! armed_state,
    {keep_state_and_data, [{state_timeout, 30, state_fired}]};
counting(state_timeout, Msg, #{pid := Pid}) ->
    Pid ! {state_timeout, Msg},
    keep_state_and_data;
counting(cast, change, Data) ->
    {next_state, other, Data};
counting(cast, arm_generic, #{pid := Pid}) ->
    Pid ! armed_generic,
    {keep_state_and_data, [{{timeout, g}, 30, generic_fired}]};
counting(cast, cancel_generic, _Data) ->
    {keep_state_and_data, [{{timeout, g}, cancel}]};
counting({timeout, g}, Msg, #{pid := Pid}) ->
    Pid ! {generic_timeout, Msg},
    keep_state_and_data;
counting(cast, zero, #{pid := Pid}) ->
    Pid ! armed_zero,
    {keep_state_and_data, [{timeout, 0, zero_fired}, {next_event, internal, first}]};
counting(internal, first, #{pid := Pid}) ->
    Pid ! internal_first,
    keep_state_and_data;
counting(cast, hibernate, _Data) ->
    {keep_state_and_data, [hibernate]};
counting({call, From}, status, _Data) ->
    {keep_state_and_data, [{reply, From, counting}]}.

%% handle_event_function mode
handle_event(enter, OldState, State, #{pid := Pid}) ->
    Pid ! {enter, OldState, State},
    keep_state_and_data;
handle_event({call, From}, get, State, _Data) ->
    {keep_state_and_data, [{reply, From, State}]};
handle_event({call, From}, to_b, a, Data) ->
    {next_state, b, Data, [{reply, From, moved}]};
handle_event({call, From}, repeat, b, Data) ->
    {repeat_state, Data, [{reply, From, repeated}]}.

%% EXPECT: sys_gen_server_ok
%% OTP parity for the sys protocol on a gen_server (NERA-716 part 6): get_state,
%% replace_state, get_status, suspend, resume, gen_server:stop/1,3 and
%% send_request with receive_response. The trace lines are the same on BEAM.
-module(sys_gen_server).
-export([test/0, init/1, handle_call/3, handle_cast/2, terminate/2]).

test() ->
    {ok, Pid} = gen_server:start(?MODULE, {state, 1}, []),
    t(get_state, sys:get_state(Pid)),
    t(replace_state, sys:replace_state(Pid, fun({state, N}) -> {state, N + 41} end)),
    t(after_replace, gen_server:call(Pid, get)),
    {status, Pid, {module, Mod}, [_PDict, running, _Parent, _Debug, _Specific]} = sys:get_status(Pid),
    t(status_module, Mod),
    t(suspend, sys:suspend(Pid)),
    Self = self(),
    spawn(fun() -> Self ! {late, gen_server:call(Pid, get)} end),
    receive {late, _} -> t(suspended_call_answered, wrong) after 100 -> t(suspended_call_waits, ok) end,
    t(resume, sys:resume(Pid)),
    receive {late, R} -> t(resumed_call, R) after 1000 -> t(resumed_call, timeout) end,
    t(error_state_roundtrip, begin
          sys:replace_state(Pid, fun(_) -> {error, kept} end),
          sys:get_state(Pid)
      end),
    sys:replace_state(Pid, fun(_) -> {state, 5} end),

    %% send_request and the collection forms
    Req = gen_server:send_request(Pid, get),
    t(send_request, gen_server:receive_response(Req, 1000)),
    C0 = gen_server:reqids_new(),
    t(empty_collection, gen_server:receive_response(C0, 10, true)),
    C1 = gen_server:send_request(Pid, get, first, C0),
    C2 = gen_server:send_request(Pid, get, second, C1),
    t(reqids_size, gen_server:reqids_size(C2)),
    {{reply, {state, 5}}, L1, C3} = gen_server:receive_response(C2, 1000, true),
    {{reply, {state, 5}}, L2, C4} = gen_server:receive_response(C3, 1000, true),
    t(labels, lists:sort([L1, L2])),
    t(drained, gen_server:receive_response(C4, 10, true)),
    Slow = gen_server:send_request(Pid, slow),
    t(request_timeout, gen_server:receive_response(Slow, 20)),
    Dead = gen_server:send_request(nera_no_such_server, get),
    t(request_noproc, case gen_server:receive_response(Dead, 1000) of
                           {error, {noproc, _}} -> noproc;
                           Other -> Other
                       end),

    %% stop/1,3 run terminate/2 and return ok
    {ok, P2} = gen_server:start(?MODULE, {state, 0}, []),
    gen_server:call(P2, {monitor_terminate, self()}),
    t(stop, gen_server:stop(P2)),
    receive terminated -> t(terminate_ran, ok) after 1000 -> t(terminate_ran, no) end,
    t(stopped, is_process_alive(P2)),
    {ok, P3} = gen_server:start(?MODULE, {state, 0}, []),
    Mon = monitor(process, P3),
    t(stop_reason, catch gen_server:stop(P3, crash_reason, 1000)),
    receive {'DOWN', Mon, process, P3, DR} -> t(down_reason, DR) after 1000 -> t(down_reason, none) end,
    t(stop_noproc, catch gen_server:stop(P3)),
    io:format("sys_gen_server_ok~n").

t(Tag, Value) -> io:format("~p: ~w~n", [Tag, Value]).

init(Arg) -> {ok, Arg}.

handle_call(get, _From, State) -> {reply, State, State};
handle_call(slow, From, State) ->
    spawn(fun() -> timer:sleep(200), gen_server:reply(From, late) end),
    {noreply, State};
handle_call({monitor_terminate, Pid}, _From, _State) -> {reply, ok, {notify, Pid}}.

handle_cast(_, State) -> {noreply, State}.

terminate(crash_reason, _) -> ok;
terminate(_, {notify, Pid}) -> Pid ! terminated, ok;
terminate(_, _) -> ok.
